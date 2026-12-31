use crate::runtime::paper::{Click, Clicked};
use crate::{
    Result,
    auth::{self, CipherReader, CipherWriter, VerifiedProfile},
    packets,
    player_inventory::InventoryHandle,
    player_session::LoginAdmission,
    players::{Identity, PacketBatch, PlayerError, PlayerHandle, Position},
    portals::PortalKind,
    runtime::{BlockInteraction, State, World},
    world_view,
};
use md5::{Digest, Md5};
use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    sync::{mpsc, watch},
    task::JoinHandle,
    time::{Instant, timeout, timeout_at},
};
use uuid::Uuid;
use zerqon_plugin_api::Subscription;
#[cfg(test)]
use zerqon_protocol::codec::read_frame;
use zerqon_protocol::{
    MINECRAFT_VERSION, PROTOCOL_VERSION,
    codec::{get_string, get_varint, put_string, put_varint, take, write_frame},
    inbound::{ConnectionBudget, InboundPacket, read_frame_budgeted},
};
use zerqon_world::Dimension;

mod proxy_protocol;

#[cfg(test)]
mod budget_wire_tests;
#[cfg(test)]
mod chunk_publication_tests;
#[cfg(test)]
mod control_write_tests;

struct Reader {
    io: Box<dyn AsyncRead + Unpin + Send>,
    budget: ConnectionBudget,
    compression: Option<usize>,
    limit: usize,
    deadline: Duration,
    shutdown: watch::Receiver<bool>,
}
struct Writer {
    io: Box<dyn AsyncWrite + Unpin + Send>,
    compression: Option<usize>,
    deadline: Duration,
    shutdown: watch::Receiver<bool>,
    _control_transport: Option<crate::player_control::TransportGuard>,
}
impl Reader {
    async fn packet(&mut self) -> Result<InboundPacket> {
        if *self.shutdown.borrow() {
            return Err("server stopping".into());
        }
        tokio::select! {result=timeout(self.deadline,read_frame_budgeted(&mut self.io,self.limit,self.compression,&self.budget))=>Ok(result??),_=self.shutdown.changed()=>Err("server stopping".into())}
    }
}
impl Writer {
    async fn send_control(
        &mut self,
        request: crate::player_control::QueuedMessage,
        key: crate::player_control::SessionKey,
    ) -> Result<()> {
        if let Some(writing) = request.begin_write(key) {
            match self.send(writing.packet()).await {
                Ok(()) => writing.finish_written(),
                Err(error) => {
                    writing.finish_closed();
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    async fn send_all<P: AsRef<[u8]>>(
        &mut self,
        packets: impl IntoIterator<Item = P>,
    ) -> Result<()> {
        if *self.shutdown.borrow() {
            return Err("server stopping".into());
        }
        let mut framed = Vec::new();
        for packet in packets {
            zerqon_protocol::codec::encode_frame(packet.as_ref(), self.compression, &mut framed)?;
        }
        if framed.is_empty() {
            return Ok(());
        }
        self.send_frame(&framed).await
    }

    async fn send_frame(&mut self, framed: &[u8]) -> Result<()> {
        if *self.shutdown.borrow() {
            return Err("server stopping".into());
        }
        tokio::select! {
            result = timeout(self.deadline, async {
                self.io.write_all(framed).await?;
                self.io.flush().await
            }) => { result??; Ok(()) },
            _ = self.shutdown.changed() => Err("server stopping".into()),
        }
    }

    async fn send(&mut self, packet: &[u8]) -> Result<()> {
        if *self.shutdown.borrow() {
            return Err("server stopping".into());
        }
        tokio::select! {
            result=timeout(self.deadline,write_frame(&mut self.io,packet,self.compression))=>{result??;Ok(())},
            _=self.shutdown.changed()=>Err("server stopping".into()),
        }
    }
}
struct AbortTask<T>(JoinHandle<T>);
impl<T> Drop for AbortTask<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub async fn handle(mut socket: TcpStream, state: Arc<State>) -> Result<()> {
    socket.set_nodelay(true)?;
    let peer =
        proxy_protocol::client_ip(&mut socket, &state.settings, state.shutdown.subscribe()).await?;
    let (read, write) = socket.into_split();
    let deadline = Duration::from_secs(state.settings.connection_timeout_seconds);
    let mut reader = Reader {
        io: Box::new(read),
        budget: state
            .packet_budget
            .connection(state.settings.connection_packet_memory_mib * 1024 * 1024)?,
        compression: None,
        limit: state.settings.max_packet_bytes.min(65536),
        deadline,
        shutdown: state.shutdown.subscribe(),
    };
    let mut writer = Writer {
        io: Box::new(write),
        compression: None,
        deadline,
        shutdown: state.shutdown.subscribe(),
        _control_transport: None,
    };
    let packet = reader.packet().await?;
    let mut view = packet.as_slice();
    if get_varint(&mut view)? != 0 {
        return Err("expected handshake".into());
    }
    let protocol = get_varint(&mut view)?;
    get_string(&mut view, 255)?;
    take(&mut view, 2)?;
    let intent = get_varint(&mut view)?;
    if !view.is_empty() {
        return Err("trailing handshake bytes".into());
    }
    drop(packet);
    if intent == 1 {
        return status(&mut reader, &mut writer, &state).await;
    }
    if intent != 2 && intent != 3 {
        return Err("unsupported handshake intent".into());
    }
    if !state
        .throttle
        .lock()
        .map_err(|_| "connection throttle poisoned")?
        .admit(peer, std::time::Instant::now())
    {
        return login_disconnect(
            &mut writer,
            "Connection throttled! Please wait before reconnecting.",
        )
        .await;
    }
    if protocol != PROTOCOL_VERSION {
        return login_disconnect(
            &mut writer,
            if protocol < PROTOCOL_VERSION {
                "Outdated client! Please use 26.3"
            } else {
                "Outdated server! I'm still on 26.3"
            },
        )
        .await;
    }
    if state.world.is_none() {
        return login_disconnect(
            &mut writer,
            "Zerqon is running in status-only diagnostic mode",
        )
        .await;
    }
    let hello = reader.packet().await?;
    let mut view = hello.as_slice();
    if get_varint(&mut view)? != 0 {
        return Err("expected login hello".into());
    }
    let name = get_string(&mut view, 16)?.to_owned();
    take(&mut view, 16)?;
    if !view.is_empty()
        || name.is_empty()
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return login_disconnect(&mut writer, "Invalid username").await;
    }
    drop(hello);
    if !state.settings.allow_java_clients && !state.settings.allow_horizon_clients {
        return login_disconnect(
            &mut writer,
            crate::client_policy::PolicyError::AllDisabled.disconnect_reason(),
        )
        .await;
    }
    let profile = if let Some(authenticator) = &state.auth {
        let token = auth::fresh_verify_token()?;
        let mut request = vec![1];
        put_string("", &mut request);
        bytes(authenticator.public_key_der(), &mut request);
        bytes(&token, &mut request);
        request.push(1);
        writer.send(&request).await?;
        let response = reader.packet().await?;
        let mut view = response.as_slice();
        if get_varint(&mut view)? != 1 {
            return Err("expected encryption response".into());
        }
        let secret = byte_array(&mut view, 512)?;
        let challenge = byte_array(&mut view, 512)?;
        if !view.is_empty() {
            return Err("trailing encryption response".into());
        }
        let shared = authenticator.verify_response(secret, challenge, &token)?;
        drop(response);
        reader.io = Box::new(CipherReader::new(reader.io, &shared));
        writer.io = Box::new(CipherWriter::new(writer.io, &shared));
        let hash = auth::session_hash(&shared, authenticator.public_key_der());
        match authenticator.authenticate(&name, &hash, None).await {
            Ok(profile) => profile,
            Err(error) => {
                login_disconnect(&mut writer, &error.to_string()).await?;
                return Err(error.into());
            }
        }
    } else {
        VerifiedProfile {
            uuid: offline_uuid(&name),
            name,
            properties: Vec::new(),
        }
    };
    let denial = state
        .access
        .lock()
        .map_err(|_| "access lists poisoned")?
        .check(profile.uuid, Some(peer), state.is_operator(profile.uuid));
    if let Err(denial) = denial {
        tracing::info!(player = %profile.name, ip = ?peer, reason = denial.message(), "Login denied");
        return login_disconnect(&mut writer, &denial.message()).await;
    }
    {
        let state = Arc::clone(&state);
        let (uuid, name) = (profile.uuid, profile.name.clone());
        tokio::task::spawn_blocking(move || {
            if let Ok(mut access) = state.access.lock()
                && let Err(error) = access.remember(uuid, &name)
            {
                tracing::warn!(%error, "Could not update usercache.json");
            }
        });
    }
    let stop = state.lifecycle.token();
    let admission_deadline = Instant::now() + deadline;
    let admission = tokio::select! {
        biased;
        _ = stop.cancelled() => return Err(crate::lifecycle::Stopped.into()),
        result = timeout_at(admission_deadline, state.sessions.wait_for_login(profile.uuid)) => {
            match result {
                Ok(admission) => admission,
                Err(_) => return login_disconnect(&mut writer, "Previous connection is still closing; please try again").await,
            }
        },
    };
    stop.check()?;
    if Instant::now() >= admission_deadline {
        return login_disconnect(
            &mut writer,
            "Previous connection is still closing; please try again",
        )
        .await;
    }
    if matches!(admission, LoginAdmission::Active) {
        return login_disconnect(&mut writer, &PlayerError::Duplicate.to_string()).await;
    }
    let Ok(slot) = Arc::clone(&state.slots).try_acquire_owned() else {
        return login_disconnect(&mut writer, "The server is full!").await;
    };
    let (outbound, packets) = mpsc::channel(32);
    let (disconnect_tx, disconnect_rx) = watch::channel(false);
    let identity = Identity {
        uuid: profile.uuid,
        name: profile.name.clone(),
        properties: profile
            .properties
            .iter()
            .map(|property| {
                (
                    property.name.clone(),
                    property.value.clone(),
                    property.signature.clone(),
                )
            })
            .collect(),
    };
    let registration = match state
        .players
        .reserve(identity, outbound.clone(), disconnect_tx)
    {
        Ok(handle) => handle,
        Err(error) => {
            return login_disconnect(&mut writer, &error.to_string()).await;
        }
    };
    let inventory = match state
        .inventories
        .as_ref()
        .ok_or("inventory service unavailable")?
        .open(profile.uuid, registration.id())
        .await
    {
        Ok(inventory) => inventory,
        Err(error) => {
            tracing::error!(uuid=%profile.uuid,%error,"Player inventory load failed");
            login_disconnect(
                &mut writer,
                "Could not load player inventory; contact the server operator",
            )
            .await?;
            return Err(error.into());
        }
    };
    if let Some(threshold) = state.properties.compression_threshold {
        let mut compression = vec![3];
        put_varint(threshold as i32, &mut compression);
        writer.send(&compression).await?;
        reader.compression = Some(threshold);
        writer.compression = Some(threshold);
    }
    let mut success = vec![2];
    success.extend_from_slice(profile.uuid.as_bytes());
    put_string(&profile.name, &mut success);
    put_varint(profile.properties.len() as i32, &mut success);
    for property in &profile.properties {
        put_string(&property.name, &mut success);
        put_string(&property.value, &mut success);
        success.push(u8::from(property.signature.is_some()));
        if let Some(signature) = &property.signature {
            put_string(signature, &mut success);
        }
    }
    success.extend_from_slice(Uuid::new_v4().as_bytes());
    writer.send(&success).await?;
    if reader.packet().await?.as_slice() != [3] {
        return Err("expected login acknowledgement".into());
    }
    let mut client_profile = crate::client_policy::Negotiation::new(
        state.settings.allow_java_clients,
        state.settings.allow_horizon_clients,
        std::time::Instant::now(),
        deadline,
    )?;
    configuration_send(
        &mut writer,
        crate::client_policy::PROBE_PACKET,
        &client_profile,
    )
    .await?;
    configuration_send(&mut writer, &packets::known_packs(), &client_profile).await?;
    let mut known = None;
    for _ in 0..32 {
        let packet = configuration_packet(&mut reader, &client_profile).await?;
        let mut view = packet.as_slice();
        match get_varint(&mut view)? {
            7 => {
                let count = get_varint(&mut view)?;
                if !(0..=16).contains(&count) {
                    return Err("invalid known packs".into());
                }
                let mut has_core = false;
                for _ in 0..count {
                    let namespace = get_string(&mut view, 32767)?;
                    let id = get_string(&mut view, 32767)?;
                    let version = get_string(&mut view, 32767)?;
                    has_core |= namespace == "minecraft" && id == "core" && version == "26.3";
                }
                if !view.is_empty() {
                    return Err("trailing known packs".into());
                }
                known = Some(has_core);
                break;
            }
            0 => {}
            2 => {
                if let Err(error) =
                    client_profile.observe_custom_payload(view, std::time::Instant::now())
                {
                    configuration_send(
                        &mut writer,
                        &disconnect(2, error.disconnect_reason()),
                        &client_profile,
                    )
                    .await?;
                    return Ok(());
                }
            }
            _ => return Err("unexpected configuration packet".into()),
        }
    }
    let data = state.data.as_ref().ok_or("game data unavailable")?;
    let configuration = if known.ok_or("missing known packs response")? {
        data.configuration_packets()
    } else if let Some(full) = data.full_configuration_packets() {
        full
    } else {
        configuration_send(
            &mut writer,
            &disconnect(2, "The client must provide Minecraft 26.3 built-in data"),
            &client_profile,
        )
        .await?;
        return Ok(());
    };
    match client_profile.finish(std::time::Instant::now()) {
        Ok(profile) => tracing::debug!(?profile, "Client capability negotiation complete"),
        Err(error) => {
            configuration_send(
                &mut writer,
                &disconnect(2, error.disconnect_reason()),
                &client_profile,
            )
            .await?;
            return Ok(());
        }
    }
    configuration_send(
        &mut writer,
        &packets::configuration_brand(&state.settings.server_brand),
        &client_profile,
    )
    .await?;
    for packet in configuration {
        configuration_send(&mut writer, packet, &client_profile).await?;
    }
    let mut finished = false;
    for _ in 0..32 {
        let packet = configuration_packet(&mut reader, &client_profile).await?;
        if packet.as_slice() == [3] {
            finished = true;
            break;
        }
        let mut view = packet.as_slice();
        match get_varint(&mut view)? {
            0 => {}
            2 => {
                if let Err(error) =
                    client_profile.observe_custom_payload(view, std::time::Instant::now())
                {
                    configuration_send(
                        &mut writer,
                        &disconnect(2, error.disconnect_reason()),
                        &client_profile,
                    )
                    .await?;
                    return Ok(());
                }
            }
            _ => return Err("expected finish configuration".into()),
        }
    }
    if !finished {
        return Err("configuration did not finish".into());
    }
    configuration_deadline(&client_profile)?;
    if let Ok(mut addresses) = state.addresses.lock() {
        addresses.insert(profile.uuid, peer);
    }
    let session = crate::player_session::ConnectionSession::new(
        Arc::clone(&state),
        profile.uuid,
        profile.name.clone(),
        registration,
        inventory,
        slot,
    )?;
    let resources = session.resources();
    let result = play(
        (reader, writer),
        Arc::clone(&state),
        &profile,
        (&resources.registration, &resources.inventory),
        packets,
        disconnect_rx,
        &session,
    )
    .await;
    drop(resources);
    if let Err(error) = &result
        && !error.is::<Kicked>()
    {
        tracing::debug!(player = %profile.name, %error, "Play session ended with an error");
    }
    let result = match result {
        Err(error) if error.is::<Kicked>() => Ok(()),
        other => other,
    };
    let cleanup = session.close().await;
    if let Ok(mut addresses) = state.addresses.lock() {
        addresses.remove(&profile.uuid);
    }
    match (result, cleanup) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Err(error), Err(cleanup)) => Err(format!("{error}; player cleanup: {cleanup}").into()),
    }
}

async fn configuration_packet(
    reader: &mut Reader,
    profile: &crate::client_policy::Negotiation,
) -> Result<InboundPacket> {
    let deadline = configuration_deadline(profile)?;
    let packet = tokio::time::timeout_at(deadline, reader.packet())
        .await
        .map_err(|_| "client capability negotiation timed out")??;
    configuration_deadline(profile)?;
    Ok(packet)
}

async fn configuration_send(
    writer: &mut Writer,
    packet: &[u8],
    profile: &crate::client_policy::Negotiation,
) -> Result<()> {
    let deadline = configuration_deadline(profile)?;
    tokio::time::timeout_at(deadline, writer.send(packet))
        .await
        .map_err(|_| "client capability negotiation timed out")??;
    configuration_deadline(profile)?;
    Ok(())
}

fn configuration_deadline(profile: &crate::client_policy::Negotiation) -> Result<Instant> {
    let deadline = Instant::from_std(profile.deadline());
    if Instant::now() >= deadline {
        return Err("client capability negotiation timed out".into());
    }
    Ok(deadline)
}

async fn status(reader: &mut Reader, writer: &mut Writer, state: &State) -> Result<()> {
    if reader.packet().await?.as_slice() != [0] {
        return Err("expected status request".into());
    }
    let status = serde_json::json!({"version":{"name":MINECRAFT_VERSION,"protocol":PROTOCOL_VERSION},"players":{"max":state.properties.max_players,"online":state.online()},"description":{"text":state.properties.motd},"enforcesSecureChat":false});
    let mut packet = vec![0];
    put_string(&status.to_string(), &mut packet);
    writer.send(&packet).await?;
    let ping = reader.packet().await?;
    if ping.len() != 9 || ping[0] != 1 {
        return Err("invalid status ping".into());
    }
    writer.send(&ping).await
}
async fn login_disconnect(writer: &mut Writer, message: &str) -> Result<()> {
    let mut packet = vec![0];
    put_string(
        &serde_json::json!({"text":message}).to_string(),
        &mut packet,
    );
    writer.send(&packet).await
}
fn disconnect(id: u8, message: &str) -> Vec<u8> {
    let mut packet = packets::system_chat(message);
    packet[0] = id;
    packet.pop();
    packet
}
fn bytes(value: &[u8], out: &mut Vec<u8>) {
    put_varint(value.len() as i32, out);
    out.extend_from_slice(value);
}
fn byte_array<'a>(view: &mut &'a [u8], max: usize) -> Result<&'a [u8]> {
    let length = get_varint(view)?;
    if length < 0 || length as usize > max {
        return Err("byte array exceeds limit".into());
    }
    Ok(take(view, length as usize)?)
}
pub(crate) fn offline_uuid(name: &str) -> Uuid {
    let mut bytes: [u8; 16] = Md5::digest(format!("OfflinePlayer:{name}").as_bytes()).into();
    bytes[6] = (bytes[6] & 0x0f) | 0x30;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

struct PlayState {
    mining: Option<MiningAttempt>,
    radius: i32,
    loaded: HashSet<(i32, i32)>,
    center: (i32, i32),
    position: (f64, f64, f64),
    rotation: (f32, f32),
    desired: HashSet<(i32, i32)>,
    stream: Option<AbortTask<Result<()>>>,
    stream_epoch: u64,
    streaming: bool,
    chunk_count: i32,
    last_keepalive: Instant,
    outstanding: Option<(i64, Instant)>,
    nonce: i64,
    bar: Uuid,
    show_bar: bool,
    teleport_confirmed: bool,
    teleport_id: i32,
    last_ack_sequence: u64,
    boundary_notice: bool,
    rate_start: Instant,
    packet_count: u32,
    inventory_count: u32,
    flying: bool,
    chat: crate::chat::SpamGuard,
    last_action: Instant,
    motion: crate::movement::MovementGuard,
    portal: PortalTimer,
}

struct PortalTimer {
    block: Option<[i32; 3]>,
    here: Option<PortalKind>,
    since: u64,
    blocked: bool,
}

impl Default for PortalTimer {
    fn default() -> Self {
        Self {
            block: None,
            here: None,
            since: 0,
            blocked: true,
        }
    }
}

struct MiningAttempt {
    block: zerqon_inventory::BlockPosition,
    expected: u32,
    held: zerqon_inventory::Slot,
    started: u64,
}

struct ReceivedPacket {
    sequence: u64,
    packet: Result<InboundPacket>,
    counted: bool,
}
struct Meal {
    hand: zerqon_inventory::Hand,
    stack: zerqon_inventory::ItemStack,
    slot: usize,
    finish_tick: u64,
    mode: crate::game_mode::GameMode,
}

/// A bundle held in use: one stack falls out at once and, after half a
/// second, another every second tick.
struct Emptying {
    hand: zerqon_inventory::Hand,
    started: u64,
    dropped: u64,
}

impl Emptying {
    const LAST: u64 = 200;

    fn due(&self, now: u64) -> u64 {
        let passed = now.saturating_sub(self.started).min(Self::LAST - 1);
        1 + passed.saturating_sub(10) / 2
    }
}

struct PendingNotice {
    next: crate::updates::NotificationState,
    completion: std::pin::Pin<
        Box<dyn std::future::Future<Output = crate::player_control::ControlOutcome> + Send>,
    >,
}

struct PendingChunk {
    epoch: u64,
    x: i32,
    z: i32,
    snapshot: crate::runtime::ChunkSnapshotFence,
    completion: std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<crate::runtime::PreparedChunk>> + Send>,
    >,
}

impl PendingChunk {
    fn new(
        world: &Arc<World>,
        x: i32,
        z: i32,
        epoch: u64,
        deadline: Instant,
        stop: crate::lifecycle::StopToken,
        compression: Option<usize>,
    ) -> Self {
        let world = Arc::clone(world);
        let snapshot = crate::runtime::ChunkSnapshotFence::default();
        let worker_snapshot = snapshot.clone();
        Self {
            epoch,
            x,
            z,
            snapshot,
            completion: Box::pin(async move {
                world
                    .prepare_transfer(x, z, &stop, deadline, worker_snapshot, compression)
                    .await
            }),
        }
    }
}

async fn kick(writer: &mut Writer, player: &str, reason: &str) -> Result<()> {
    tracing::info!(player, reason, "Kicked");
    writer.send(&packets::play_disconnect(reason)).await
}

async fn send_outbound_batch(
    writer: &mut Writer,
    inventory: &InventoryHandle,
    batch: PacketBatch,
) -> Result<()> {
    if batch.closes() {
        writer.send_all(batch).await?;
        return Err(Kicked.into());
    }
    if inventory.allow_outbound(&batch) {
        writer.send_all(batch.wire_packets()).await?;
    }
    Ok(())
}

/// During a large join the socket can be ready for hundreds of cached chunks.
/// Service an existing backlog first, but bound the burst so a stream of
/// broadcasts cannot starve Keep Alive, client input or chunk preparation.
async fn relieve_backlog(
    writer: &mut Writer,
    inventory: &InventoryHandle,
    outbound: &mut mpsc::Receiver<PacketBatch>,
    pending: Option<&crate::runtime::ChunkSnapshotFence>,
    held: Option<&PacketBatch>,
) -> Result<()> {
    if held.is_some() || pending.is_some() || outbound.len() < 8 {
        return Ok(());
    }
    for _ in 0..8 {
        let Ok(batch) = outbound.try_recv() else {
            break;
        };
        send_outbound_batch(writer, inventory, batch).await?;
    }
    Ok(())
}

#[derive(Debug)]
pub struct Kicked;

impl std::fmt::Display for Kicked {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("player was kicked")
    }
}

impl std::error::Error for Kicked {}

async fn hold_or_send_outbound(
    writer: &mut Writer,
    inventory: &InventoryHandle,
    batch: PacketBatch,
    snapshot: Option<&crate::runtime::ChunkSnapshotFence>,
    held: &mut Option<PacketBatch>,
) -> Result<()> {
    if snapshot.is_some_and(crate::runtime::ChunkSnapshotFence::started) {
        if held.is_some() {
            return Err("chunk publication already holds an outbound batch".into());
        }
        *held = Some(batch);
        Ok(())
    } else {
        send_outbound_batch(writer, inventory, batch).await
    }
}

async fn publish_prepared_chunk(
    writer: &mut Writer,
    inventory: &InventoryHandle,
    play: &mut PlayState,
    preparing: PendingChunk,
    result: Result<crate::runtime::PreparedChunk>,
    held: &mut Option<PacketBatch>,
) -> Result<()> {
    match result {
        Ok(packet) => {
            if preparing.epoch == play.stream_epoch
                && play.desired.contains(&(preparing.x, preparing.z))
            {
                if packet.framed {
                    writer.send_frame(packet.bytes()).await?;
                } else {
                    writer.send(packet.bytes()).await?;
                }
                play.loaded.insert((preparing.x, preparing.z));
                play.chunk_count += 1;
            }
        }
        Err(error) if World::missing_imported_chunk(error.as_ref()) => {}
        Err(error) => return Err(error),
    }
    if let Some(batch) = held.take() {
        send_outbound_batch(writer, inventory, batch).await?;
    }
    Ok(())
}

/// Maintain the same FIFO and chunk publication fence while an ordered world
/// operation waits for its turn. The next gameplay packet remains unread.
struct GameplayOutput<'a> {
    writer: &'a mut Writer,
    inventory: &'a InventoryHandle,
    outbound: &'a mut mpsc::Receiver<PacketBatch>,
    pending: &'a mut Option<PendingChunk>,
    held: &'a mut Option<PacketBatch>,
}

impl GameplayOutput<'_> {
    /// Cancel the old chunk snapshot and deliver only the old world's prefix
    /// before the respawn packet. Leave later packets queued for the new world.
    async fn finish_previous_dimension(&mut self, before_change: usize) -> Result<()> {
        self.pending.take();
        if let Some(batch) = self.held.take() {
            send_outbound_batch(self.writer, self.inventory, batch).await?;
        }
        for _ in 0..before_change {
            let batch = self.outbound.try_recv()?;
            send_outbound_batch(self.writer, self.inventory, batch).await?;
        }
        Ok(())
    }

    async fn wait<T>(&mut self, play: &mut PlayState, work: impl Future<Output = T>) -> Result<T> {
        let (done, mut completed) = tokio::sync::oneshot::channel();
        let operation = async {
            let result = work.await;
            // A transport failure may already have stopped the reader.
            let _ = done.send(());
            result
        };
        let publish = async {
            loop {
                let fenced = self
                    .pending
                    .as_ref()
                    .is_some_and(|chunk| chunk.snapshot.started());
                tokio::select! {
                    biased;
                    _ = &mut completed => break Result::Ok(()),
                    result = async { self.pending.as_mut().expect("chunk branch is enabled").completion.as_mut().await }, if self.pending.is_some() => {
                        let chunk = self.pending.take().expect("chunk branch is enabled");
                        publish_prepared_chunk(self.writer, self.inventory, play, chunk, result, self.held).await?;
                    },
                    batch = self.outbound.recv(), if self.held.is_none() && !fenced => {
                        let batch = batch.ok_or("outbound channel closed")?;
                        let snapshot = self.pending.as_ref().map(|chunk| &chunk.snapshot);
                        hold_or_send_outbound(self.writer, self.inventory, batch, snapshot, self.held).await?;
                    },
                }
            }
        };
        // Never cancel an admitted transaction on a socket error, or interrupt
        // a partially written frame on commit. Poll both until they settle.
        let (result, delivery) = tokio::join!(biased; operation, publish);
        delivery?;
        Ok(result)
    }
}

async fn play(
    (mut reader, mut writer): (Reader, Writer),
    state: Arc<State>,
    profile: &VerifiedProfile,
    (registration, inventory): (&PlayerHandle, &InventoryHandle),
    mut outbound: mpsc::Receiver<PacketBatch>,
    mut disconnected: watch::Receiver<bool>,
    session: &crate::player_session::ConnectionSession,
) -> Result<()> {
    let (incoming_tx, mut incoming) = mpsc::channel(32);
    let _reader_task = AbortTask(tokio::spawn(async move {
        let mut sequence = 0_u64;
        while let Some(next) = sequence.checked_add(1) {
            sequence = next;
            let packet = reader.packet().await;
            let failed = packet.is_err();
            if incoming_tx
                .send(ReceivedPacket {
                    sequence,
                    packet,
                    counted: false,
                })
                .await
                .is_err()
                || failed
            {
                break;
            }
        }
    }));
    let data = state.data.as_ref().ok_or("game data unavailable")?;
    let overworld = state.world.as_ref().ok_or("world unavailable")?;
    let spawn = overworld.spawn();
    let saved = inventory.saved_location()?;
    let restored = saved
        .as_ref()
        .filter(|location| state.world_in(location.dimension).is_some());
    let mut dimension = restored.map_or(Dimension::Overworld, |location| location.dimension);
    let mut world = state.world_in(dimension).unwrap_or(overworld);
    let initial = match restored {
        Some(location) => location.position(),
        None => state.world_spawn().await?,
    };
    let (game_mode, previous_game_mode) = inventory.modes()?;
    registration.initialize_game_mode(game_mode)?;
    if let Some(location) = &saved {
        registration.restore_health(location.health, location.hunger)?;
        registration.restore_effects(location.effects.clone())?;
    }
    writer
        .send(&packets::login(
            registration.id(),
            state.properties.max_players as i32,
            state.properties.view_distance as i32,
            data.dimension_types[dimension.index()],
            dimension.key(),
            game_mode,
            previous_game_mode,
            state.properties.online_mode,
            {
                use crate::runtime::rules::Rule;
                let on = |rule| state.players.rules.enabled(rule);
                [
                    on(Rule::ReducedDebug),
                    !on(Rule::Respawn),
                    on(Rule::LimitedCrafting),
                ]
            },
        ))
        .await?;
    writer.send(&packets::abilities(game_mode, false)).await?;
    if let Some(inventories) = &state.inventories {
        writer
            .send(inventories.crafting().stonecutting.packet())
            .await?;
    }
    writer
        .send(&crate::entity_packets::health(
            registration.health()?,
            i32::from(saved.as_ref().map_or(20, |s| s.hunger.level)),
            saved.as_ref().map_or(5.0, |s| s.hunger.saturation),
        ))
        .await?;
    for packet in inventory.full_sync().await? {
        writer.send(&packet).await?;
    }
    {
        let _gameplay = state.gameplay.read().await;
        registration.move_to(initial)?;
        registration.set_dimension(dimension)?;
        registration.activate()?;
    }
    if inventory.has_pending_table()? {
        state
            .close_inventory(profile.uuid, registration.id(), inventory)
            .await?;
    }
    let level = state.player_level(profile.uuid);
    let commands = state.command_names(level);
    writer
        .send(&packets::command_tree(
            &commands.iter().map(String::as_str).collect::<Vec<_>>(),
            level,
        ))
        .await?;
    writer.send(&overworld.time_packet()?).await?;
    writer
        .send(&packets::change_difficulty(state.players.difficulty().id()))
        .await?;
    for packet in state.pace.packets() {
        writer.send(&packet).await?;
    }
    for packet in state.board_greeting(profile.uuid)? {
        writer.send(&packet).await?;
    }
    for packet in state
        .open_journal(profile.uuid, registration.id(), &profile.name)
        .await?
    {
        writer.send(&packet).await?;
    }
    if let Some(world) = state.world_in(dimension) {
        writer.send(&world.border_packet()).await?;
    }
    if dimension == Dimension::Overworld {
        for packet in overworld.weather_packets()? {
            writer.send(&packet).await?;
        }
    }
    if overworld.existing_only() {
        writer
            .send(&packets::world_spawn(
                &spawn.dimension,
                spawn.position,
                [spawn.yaw, spawn.pitch],
            ))
            .await?;
        writer
            .send(&packets::position_rotated(
                1,
                initial.xyz,
                [initial.yaw, initial.pitch],
            ))
            .await?;
    } else {
        let [x, y, z] = spawn.position;
        writer.send(&packets::default_spawn(x, y, z)).await?;
        writer
            .send(&packets::position(
                1,
                initial.xyz[0],
                initial.xyz[1],
                initial.xyz[2],
            ))
            .await?;
    }
    writer.send(&packets::game_event(13, 0.0)).await?;
    let radius = i32::from(state.properties.view_distance);
    let loaded = HashSet::new();
    let center = world_view::center(initial.xyz[0], initial.xyz[2]);
    let position = (initial.xyz[0], initial.xyz[1], initial.xyz[2]);
    let rotation = (initial.yaw, initial.pitch);
    let desired = world_view::desired(center, radius);
    let (chunk_sender, mut chunk_events) = mpsc::channel(4);
    let stream: Option<AbortTask<Result<()>>> = None;
    let streaming = false;
    let chunk_count = 0;
    let mut maintenance = tokio::time::interval(Duration::from_secs(1));
    let mut drawing: Option<crate::player_inventory::ranged::Draw> = None;
    let mut meal: Option<Meal> = None;
    let mut emptying: Option<Emptying> = None;
    let mut meal_clock = tokio::time::interval(Duration::from_millis(50));
    meal_clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    maintenance.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let last_keepalive = Instant::now();
    let outstanding: Option<(i64, Instant)> = None;
    let nonce = 0i64;
    let bar = Uuid::new_v4();
    let show_bar = false;
    let teleport_confirmed = false;
    let teleport_id = 1i32;
    let last_ack_sequence = 0_u64;
    let mut command: Option<crate::player_session::CommandReceipt> = None;
    // The session is already visible to other players. Poll the initial
    // mob snapshot alongside the network queues, before the plugin Join
    // callback. Do not let a queued mob tick stall the socket reader.
    let initial_mobs = state.mobs_in(dimension).cloned();
    let observer = (profile.uuid, registration.id());
    let mut join = Some(Box::pin(async move {
        if let Some(mobs) = initial_mobs {
            mobs.synchronize(observer.0, observer.1).await?;
        }
        session.join().await
    }));
    let mut deferred = VecDeque::<ReceivedPacket>::new();
    let mut deferred_commands = 0_usize;
    let mut suggestion_requests = 0_u32;
    let mut last_bucket_use = None;
    let mut last_egg_use = None;
    let mut last_rocket_use = None;
    let mut last_hit: Option<Instant> = None;
    let mut elytra_wear = None;
    let mut throw_cooldowns = [0u64; 4];
    // An eye does not fly away when its owner looks at a portal frame.
    let mut frame_click = None;
    let boundary_notice = false;
    let rate_start = Instant::now();
    let packet_count = 0u32;
    let inventory_count = 0u32;
    let mut shutdown = state.shutdown.subscribe();
    let updates = state.updates.clone();
    let mut update_notifications = crate::updates::NotificationState::default();
    let mut pending_notice: Option<PendingNotice> = None;
    let mut pending_chunk: Option<PendingChunk> = None;
    let mut held_outbound: Option<PacketBatch> = None;
    let mut play = PlayState {
        mining: None,
        radius,
        loaded,
        center,
        position,
        rotation,
        desired,
        stream,
        stream_epoch: 0,
        streaming,
        chunk_count,
        last_keepalive,
        outstanding,
        nonce,
        bar,
        show_bar,
        teleport_confirmed,
        teleport_id,
        last_ack_sequence,
        boundary_notice,
        rate_start,
        packet_count,
        inventory_count,
        flying: false,
        chat: crate::chat::SpamGuard::new(std::time::Instant::now()),
        last_action: Instant::now(),
        motion: crate::movement::MovementGuard::default(),
        portal: PortalTimer::default(),
    };
    let control_key = crate::player_control::SessionKey {
        uuid: profile.uuid,
        session_id: registration.id(),
    };
    let (control_sender, mut control_receiver, control_transport) = crate::player_control::channel(
        control_key,
        state.player_control_budget.clone(),
        state.lifecycle.clone(),
        16,
    )?;
    writer._control_transport = Some(control_transport);
    let _control_binding = session.bind_control(control_sender)?;
    let mut wake_events = registration.wake_events()?;
    loop {
        if join.is_some() || play.streaming {
            relieve_backlog(
                &mut writer,
                inventory,
                &mut outbound,
                pending_chunk.as_ref().map(|chunk| &chunk.snapshot),
                held_outbound.as_ref(),
            )
            .await?;
        }
        let command_running = command.is_some();
        let joining = join.is_some();
        let ordered_work_pending = command_running || joining;
        let notice_pending = pending_notice.is_some();
        let chunk_pending = pending_chunk.is_some();
        let hold_publication = pending_chunk
            .as_ref()
            .is_some_and(|chunk| chunk.snapshot.started());
        let (received, from_deferred) = tokio::select! {
            wake=wake_events.changed()=>{
                wake?;
                let position=*wake_events.borrow_and_update();
                if let Some(position)=position && registration.health()?>0.0 && let Some(target)=registration.take_travel()? && let Some(next)=state.world_in(target){
                    leave_dimension(&state,profile.uuid,registration.id(),inventory).await;
                    let before_change = {
                        let _gameplay=state.gameplay.write().await;
                        state.players.change_dimension(profile.uuid,registration.id(),target,position,&outbound)?
                    };
                    GameplayOutput {
                        writer: &mut writer, inventory, outbound: &mut outbound,
                        pending: &mut pending_chunk, held: &mut held_outbound,
                    }.finish_previous_dimension(before_change).await?;
                    let location=state.players.saved_location(profile.uuid,registration.id())?;
                    dimension=target;
                    world=next;
                    arrive(&state,&mut writer,inventory,&mut play,&chunk_sender,dimension,position,Some((location.health,i32::from(location.hunger.level),location.hunger.saturation))).await?;
                    play.portal=PortalTimer::default();
                    continue;
                }
                if let Some(position)=position && registration.health()?>0.0{
                    play.teleport_id=play.teleport_id.checked_add(1).ok_or("teleport identifier exhausted")?;
                    play.teleport_confirmed=false;
                    play.position=(position.xyz[0],position.xyz[1],position.xyz[2]);
                    play.rotation=(position.yaw,position.pitch);
                    play.motion.reset();
                    writer.send(&packets::position_rotated(play.teleport_id,position.xyz,[position.yaw,position.pitch])).await?;
                }
                continue;
            },
            _=meal_clock.tick(), if meal.is_some() || drawing.is_some() || emptying.is_some()=>{
                if let Some(bundle) = &mut emptying {
                    let now = state.tick.load(std::sync::atomic::Ordering::Acquire);
                    let held = registration.health()? > 0.0 && inventory.held_bundle(bundle.hand)?;
                    if held && bundle.dropped < bundle.due(now) {
                        bundle.dropped += 1;
                        let hand = bundle.hand;
                        let result = state.empty_bundle(profile.uuid,registration.id(),inventory,hand).await;
                        item_response(result,&state,inventory,&mut writer).await?;
                    }
                    if !held || now >= bundle.started + Emptying::LAST {
                        emptying = None;
                        state.players.set_use_flags(profile.uuid,registration.id(),0)?;
                    }
                    continue;
                }
                if let Some(draw) = &mut drawing {
                    use crate::player_inventory::ranged::DrawState;
                    let status = draw.status(&state, inventory)?;
                    if !matches!(status, DrawState::Holding) {
                        let draw = drawing.take().expect("active draw");
                        state.players.set_use_flags(profile.uuid,registration.id(),0)?;
                        if matches!(status, DrawState::Ready) {
                            let result = draw.finish(&state,inventory).await;
                            item_response(result,&state,inventory,&mut writer).await?;
                        }
                    }
                    continue;
                }
                let pending=meal.as_ref().expect("meal timer is enabled");
                let valid=registration.health()?>0.0 && inventory.modes()?.0==pending.mode && inventory.food_in_hand(pending.hand)?.is_some_and(|(slot,stack,_)|slot==pending.slot && stack==pending.stack);
                if !valid || state.tick.load(std::sync::atomic::Ordering::Acquire)>=pending.finish_tick{
                    let pending=meal.take().expect("active meal");
                    if valid{
                        let rest=state.rest_after(profile.uuid,registration.id(),&pending.stack)?;
                        throw_cooldowns[3]=throw_cooldowns[3].max(rest);
                        let result=state.finish_eating(profile.uuid,registration.id(),inventory,pending.hand,pending.stack,pending.slot).await;
                        item_response(result,&state,inventory,&mut writer).await?;
                    }
                    state.players.set_use_flags(profile.uuid,registration.id(),0)?;
                }
                continue;
            },
            _=shutdown.changed()=>{writer.send(&disconnect(32,"Server closed")).await?;return Ok(());},
            _=disconnected.changed()=>{
                tracing::debug!(
                    player = %profile.name, joining, streaming = play.streaming,
                    loaded = play.loaded.len(), queued = outbound.len(),
                    chunk_pending, hold_publication, command_running,
                    "Outbound disconnect at play loop"
                );
                return Err("outbound queue exceeded".into());
            },
            outcome=async { pending_notice.as_mut().expect("notice branch is enabled").completion.as_mut().await }, if notice_pending => {
                let notice = pending_notice.take().expect("notice branch is enabled");
                match outcome {
                    crate::player_control::ControlOutcome::Written { .. } => update_notifications = notice.next,
                    crate::player_control::ControlOutcome::Rejected { .. } => {},
                    crate::player_control::ControlOutcome::ConnectionClosed { .. } => return Err("player control transport closed".into()),
                }
                continue;
            },
            request=control_receiver.recv()=>{
                let request = request.ok_or("player control receiver stopped")?;
                writer.send_control(request, control_key).await?;
                continue;
            },
            result=async { join.as_mut().expect("join branch is enabled").await }, if joining => {
                result?;
                join = None;
                tracing::info!(player=%profile.name,"Player joined");
                state.announce_session(profile.uuid, &crate::chat::joined(&profile.name))?;
                play.stream_epoch = play.stream_epoch.checked_add(1).ok_or("chunk stream epoch exhausted")?;
                play.stream = Some(stream_chunks(chunk_sender.clone(), play.stream_epoch, play.center, &play.desired, &play.loaded));
                play.streaming = true;
                continue;
            },
            result=async { command.as_mut().expect("command branch is enabled").wait().await }, if command_running => {
                let replies = result?;
                command = None;
                match replies {
                    Ok(replies) => for reply in replies { writer.send(&crate::answers::answer(&reply)?).await?; },
                    Err(error) => writer.send(&crate::answers::refusal(&error.to_string())).await?,
                }
                continue;
            },
            result=async { pending_chunk.as_mut().expect("chunk branch is enabled").completion.as_mut().await }, if chunk_pending => {
                let preparing = pending_chunk.take().expect("chunk branch is enabled");
                publish_prepared_chunk(&mut writer, inventory, &mut play, preparing, result, &mut held_outbound).await?;
                continue;
            },
            batch=outbound.recv(), if held_outbound.is_none() && !hold_publication=>{
                let Some(batch)=batch else{return Ok(());};
                hold_or_send_outbound(&mut writer, inventory, batch, pending_chunk.as_ref().map(|chunk| &chunk.snapshot), &mut held_outbound).await?;
                continue;
            },
            event=chunk_events.recv(), if !chunk_pending=>{
                let event = event.ok_or("chunk stream stopped")?;
                if event.epoch != play.stream_epoch { continue; }
                if let ChunkEvent::Begin(x, z) = &event.event {
                    registration.begin_chunk_view((*x, *z))?;
                }
                if let ChunkEvent::Chunk { x, z } = event.event {
                    pending_chunk = Some(PendingChunk::new(world, x, z, event.epoch, Instant::now()+writer.deadline, state.lifecycle.token(), writer.compression));
                } else if write_chunk_event(event.event,&mut writer,world,&mut play.loaded,&mut play.chunk_count).await?{play.streaming=false;}
                continue;
            },
            _=maintenance.tick()=>{
                if let Some(deadline) = elytra_wear {
                    let tick = state.tick.load(std::sync::atomic::Ordering::Acquire);
                    if !state.players.gliding(profile.uuid)? {
                        elytra_wear = None;
                    } else if tick >= deadline {
                        elytra_wear = Some(tick.saturating_add(20));
                        if inventory.modes()?.0.mortal() {
                            let result = inventory.wear_elytra().await.map_err(Into::into);
                            item_response(result, &state, inventory, &mut writer).await?;
                        }
                    }
                }
                if !notice_pending {
                    let mut next = update_notifications.clone();
                    let notice = updates.as_ref().and_then(|updates| {
                        let update = updates.borrow();
                        next.next(state.is_operator(profile.uuid), update.as_ref())
                    });
                    if let Some(message) = notice
                        && let Some(control) = state.sessions.control(control_key)
                    {
                        match control.try_system_message(&message, Instant::now() + writer.deadline, &state.lifecycle.token()) {
                            Ok(receipt) => pending_notice = Some(PendingNotice { next, completion: Box::pin(receipt.wait()) }),
                            Err(crate::player_control::ControlError::Busy) => {},
                            Err(error) => return Err(error.into()),
                        }
                    }
                }
                if play.outstanding.is_some_and(|(_,sent)|sent.elapsed()>Duration::from_secs(30)){return Err("keepalive timeout".into());}
                let idle = state.idle_minutes();
                if idle > 0 && play.last_action.elapsed() >= Duration::from_secs(u64::from(idle) * 60) && !state.is_operator(profile.uuid) {
                    kick(&mut writer, &profile.name, "You have been idle for too long!").await?;
                    return Ok(());
                }
                if play.outstanding.is_none()&&play.last_keepalive.elapsed()>=Duration::from_secs(10){play.nonce=play.nonce.wrapping_add(1);let mut packet=vec![45];packet.extend_from_slice(&play.nonce.to_be_bytes());writer.send(&packet).await?;play.outstanding=Some((play.nonce,Instant::now()));play.last_keepalive=Instant::now();}
                if play.show_bar{let (title,progress)=tpsbar_metrics(&state);for packet in packets::bossbar_update(play.bar,&title,progress){writer.send(&packet).await?;}}
                if play.stream.as_ref().is_some_and(|task|task.0.is_finished())&&let Some(mut task)=play.stream.take(){(&mut task.0).await??;}
                if !joining&&!play.streaming&&play.stream.is_none(){
                    let next=world_view::center(play.position.0,play.position.2);
                    if next!=play.center{play.center=next;play.desired=world_view::desired(play.center,play.radius);play.streaming=true;play.stream_epoch=play.stream_epoch.checked_add(1).ok_or("chunk stream epoch exhausted")?;play.stream=Some(stream_chunks(chunk_sender.clone(),play.stream_epoch,play.center,&play.desired,&play.loaded));}
                }
                continue;
            },
            packet=incoming.recv()=>(packet.ok_or("connection reader stopped")?, false),
            _=std::future::ready(()), if !ordered_work_pending && !deferred.is_empty() => (deferred.pop_front().expect("deferred branch is enabled"), true),
        };
        let ReceivedPacket {
            sequence,
            packet,
            counted,
        } = received;
        let packet = packet?;
        if !counted {
            if play.rate_start.elapsed() >= Duration::from_secs(1) {
                play.rate_start = Instant::now();
                play.packet_count = 0;
                play.inventory_count = 0;
                suggestion_requests = 0;
            }
            play.packet_count += 1;
            if play.packet_count > 500 {
                return Err("packet rate limit exceeded".into());
            }
        }
        let mut view = packet.as_slice();
        let id = get_varint(&mut view)?;
        let is_command = matches!(id, 7 | 8);
        if from_deferred && is_command {
            deferred_commands -= 1;
        }
        if !from_deferred
            && (ordered_work_pending || !deferred.is_empty())
            && matches!(
                id,
                1 | 3
                    | 7
                    | 8
                    | 12
                    | 17
                    | 18
                    | 19
                    | 20
                    | 26
                    | 30
                    | 31
                    | 32
                    | 33
                    | 39
                    | 40
                    | 41
                    | 42
                    | 43
                    | 49
                    | 53
                    | 54
                    | 57
                    | 66
                    | 67
            )
        {
            if is_command {
                zerqon_protocol::decode_command(view, id == 8)?;
            }
            if deferred.len() >= 64 || is_command && deferred_commands >= 4 {
                return Err("deferred gameplay queue exceeded".into());
            }
            deferred_commands += usize::from(is_command);
            deferred.push_back(ReceivedPacket {
                sequence,
                packet: Ok(packet),
                counted: true,
            });
            continue;
        }
        if !matches!(id, 0 | 28 | 33 | 11 | 13 | 44 | 6) {
            play.last_action = Instant::now();
        }
        let mode = inventory.modes()?.0;
        let spectator = mode == crate::game_mode::GameMode::Spectator;
        let can_interact = play.teleport_confirmed
            && !spectator
            && sequence > play.last_ack_sequence
            && !wake_events.has_changed()?
            && registration.can_interact()?;
        let mut output = GameplayOutput {
            writer: &mut writer,
            inventory,
            outbound: &mut outbound,
            pending: &mut pending_chunk,
            held: &mut held_outbound,
        };
        let edit = |action| state.edit_block(profile.uuid, registration.id(), inventory, action);
        if drawing.as_ref().is_some_and(|draw| {
            !can_interact
                || matches!(id, 12 | 18 | 19 | 57)
                || (id == 54 && draw.hand == zerqon_inventory::Hand::Main)
        }) {
            drawing = None;
            state
                .players
                .set_use_flags(profile.uuid, registration.id(), 0)?;
        }
        if emptying.as_ref().is_some_and(|bundle| {
            !can_interact || id == 54 && bundle.hand == zerqon_inventory::Hand::Main
        }) {
            emptying = None;
            state
                .players
                .set_use_flags(profile.uuid, registration.id(), 0)?;
        }
        match id {
            15 => {
                let request = get_varint(&mut view)?;
                let input = get_string(&mut view, 32_500)?;
                if !view.is_empty() {
                    return Err("trailing command suggestion bytes".into());
                }
                suggestion_requests += 1;
                let level = state.player_level(profile.uuid);
                let names = if suggestion_requests <= 32 {
                    state.command_names(level)
                } else {
                    Vec::new()
                };
                if suggestion_requests <= 32
                    && let Some(values) = output
                        .wait(
                            &mut play,
                            state.paper_suggestions(profile.uuid, registration.id(), input),
                        )
                        .await?
                {
                    let start = input.rfind(' ').map_or(0, |space| space + 1);
                    writer
                        .send(&packets::commands::answer(request, input, start, &values))
                        .await?;
                    continue;
                }
                let packet =
                    packets::commands::suggestions(request, input, &names, level, |prefix| {
                        state.known_names(prefix)
                    });
                writer.send(&packet).await?;
            }
            42 => {
                let entity = get_varint(&mut view)?;
                let action = get_varint(&mut view)?;
                let _data = get_varint(&mut view)?;
                if !view.is_empty() || !(0..=6).contains(&action) {
                    return Err("Invalid player command".into());
                }
                if entity == registration.id() && action == 0 {
                    crate::runtime::daylight::wake(&state, profile.uuid, entity).await?;
                }
                if entity == registration.id()
                    && action == 6
                    && can_interact
                    && !play.flying
                    && state
                        .players
                        .start_gliding(profile.uuid, registration.id())?
                {
                    let tick = state.tick.load(std::sync::atomic::Ordering::Acquire);
                    elytra_wear = Some(tick.saturating_add(20));
                }
            }
            43 => {
                let flags = take(&mut view, 1)?[0];
                if flags & 128 != 0 || !view.is_empty() {
                    return Err("invalid player input".into());
                }
                registration.set_movement_input(flags)?;
                if spectator && flags & 32 != 0 {
                    state.players.set_camera(profile.uuid, None)?;
                }
            }
            26 => {
                let target = get_varint(&mut view)?;
                let hand = match get_varint(&mut view)? {
                    0 => zerqon_inventory::Hand::Main,
                    1 => zerqon_inventory::Hand::Off,
                    _ => return Err("invalid interaction hand".into()),
                };
                let location = zerqon_protocol::get_lp_vec3(&mut view)?;
                if target <= 0
                    || location.iter().any(|v| !v.is_finite() || v.abs() > 32.0)
                    || !matches!(take(&mut view, 1)?[0], 0 | 1)
                    || !view.is_empty()
                {
                    return Err("invalid entity interaction".into());
                }
                let actor = (profile.uuid, registration.id());
                let vehicle = if can_interact {
                    let used = async {
                        let click = (hand, location[1]);
                        match state.use_vehicle(actor, target, hand, inventory).await? {
                            None => state.use_prop(actor, target, click, inventory).await,
                            used => Ok(used),
                        }
                    };
                    match output.wait(&mut play, used).await? {
                        Ok(vehicle) => vehicle,
                        Err(error) => {
                            tracing::debug!(%error, "Vehicle interaction rejected");
                            Some(false)
                        }
                    }
                } else {
                    None
                };
                if vehicle == Some(true) {
                    state
                        .players
                        .swing(profile.uuid, registration.id(), hand, false)?;
                }
                if vehicle.is_none()
                    && can_interact
                    && let Some(mobs) = state.mobs_in(state.dimension_of(profile.uuid))
                {
                    match mobs
                        .interact(profile.uuid, registration.id(), target, hand, inventory)
                        .await
                    {
                        Ok(crate::mobs::Reply::Done) => {
                            state
                                .players
                                .swing(profile.uuid, registration.id(), hand, false)?
                        }
                        Ok(crate::mobs::Reply::Trade(trader)) => {
                            let session = registration.id();
                            if let Err(error) =
                                state.open_trade(profile.uuid, session, trader).await
                            {
                                tracing::debug!(%error, "Trade rejected");
                            }
                        }
                        Ok(crate::mobs::Reply::Nothing) => {}
                        Err(error) => tracing::debug!(%error, "Entity interaction rejected"),
                    }
                }
            }
            // A boat with the player at the oars has moved.
            34 => {
                let mut place = [0.0; 3];
                for value in &mut place {
                    *value = f64::from_be_bytes(take(&mut view, 8)?.try_into()?);
                }
                let yaw = f32::from_be_bytes(take(&mut view, 4)?.try_into()?);
                let pitch = f32::from_be_bytes(take(&mut view, 4)?.try_into()?);
                let on_ground = take(&mut view, 1)?[0] != 0;
                let next = Position {
                    xyz: place,
                    yaw,
                    pitch,
                    on_ground,
                };
                if !view.is_empty() || !world_view::valid_position(next) {
                    return Err("invalid vehicle movement".into());
                }
                if can_interact {
                    registration.steer((place, [yaw % 360.0, pitch % 360.0]))?;
                }
            }
            35 => {
                let paddles = take(&mut view, 2)?;
                let paddles = [paddles[0] != 0, paddles[1] != 0];
                if !view.is_empty() {
                    return Err("invalid paddle packet".into());
                }
                registration.paddle(paddles)?;
            }
            12 => {
                let action = get_varint(&mut view)?;
                if !(0..=2).contains(&action) || !view.is_empty() {
                    return Err("invalid client command".into());
                }
                if action == 1 {
                    state.tell_counts(profile.uuid)?;
                }
                if action != 0 || registration.health()? > 0.0 {
                    continue;
                }
                // The tick may not have seen this death yet. Its items belong
                // here, not at the respawn point.
                output
                    .wait(
                        &mut play,
                        state.settle_deaths(Some((profile.uuid, registration.id()))),
                    )
                    .await??;
                state
                    .close_inventory(profile.uuid, registration.id(), inventory)
                    .await?;
                let (respawn, before_change) = {
                    let _gameplay = state.gameplay.write().await;
                    let respawn = respawn_point(&state, inventory, true).await?;
                    let before_change = if dimension != respawn.dimension {
                        state.players.change_dimension(
                            profile.uuid,
                            registration.id(),
                            respawn.dimension,
                            respawn.position,
                            output.outbound,
                        )?
                    } else {
                        output.outbound.len()
                    };
                    if !registration.respawn(respawn.position)? {
                        continue;
                    }
                    (respawn, before_change)
                };
                output.finish_previous_dimension(before_change).await?;
                let position = respawn.position;
                dimension = respawn.dimension;
                world = state.world_in(dimension).ok_or("world unavailable")?;
                arrive(
                    &state,
                    &mut writer,
                    inventory,
                    &mut play,
                    &chunk_sender,
                    dimension,
                    position,
                    None,
                )
                .await?;
                play.last_ack_sequence = sequence;
                if respawn.lost {
                    writer.send(&packets::game_event(0, 0.0)).await?;
                }
                let bed = inventory.respawn_place()?.is_some() && !respawn.lost;
                state
                    .paper_respawned(profile.uuid, registration.id(), dimension, position, bed)
                    .await;
            }
            40 => {
                let requested = zerqon_protocol::decode_player_abilities(view)?;
                let (mode, _) = inventory.modes()?;
                if can_interact || spectator {
                    play.flying = spectator || requested && mode.flies();
                }
                writer.send(&packets::abilities(mode, play.flying)).await?;
            }
            3 => {
                let slot = get_varint(&mut view)?;
                let item = get_varint(&mut view)?;
                if !view.is_empty() || item < -1 {
                    return Err("invalid bundle selection".into());
                }
                if can_interact {
                    inventory.choose_from_bundle(slot, item)?;
                }
            }
            47 | 48 | 51 => state.journal_packet(profile.uuid, id, view)?,
            17 | 18 | 19 | 20 | 39 | 49 | 52 | 53 | 54 | 57 => {
                play.inventory_count += 1;
                if play.inventory_count > 64 {
                    if play.inventory_count == 65 {
                        inventory_response(
                            Err(crate::player_inventory::InventoryServiceError::RateLimited),
                            inventory,
                            &mut writer,
                        )
                        .await?;
                    }
                    continue;
                }
                let policy = zerqon_inventory::InventoryPolicy {
                    creative: true,
                    can_interact,
                    allow_drops: false,
                };
                let body_offset = packet.as_slice().len() - view.len();
                if id != 54 {
                    if view.len() > 65536 {
                        return Err("Inventory packet exceeds limit".into());
                    }
                    let at_lectern = output
                        .wait(
                            &mut play,
                            state.lectern_packet(
                                profile.uuid,
                                registration.id(),
                                inventory,
                                id,
                                view,
                                can_interact,
                            ),
                        )
                        .await?;
                    match at_lectern {
                        Ok(false) => {}
                        Ok(true) => continue,
                        Err(error) => {
                            item_response(Err(error), &state, inventory, &mut writer).await?;
                            continue;
                        }
                    }
                    if output
                        .wait(
                            &mut play,
                            state.paper_menu_packet(profile.uuid, registration.id(), id, view),
                        )
                        .await??
                    {
                        continue;
                    }
                    let result = state
                        .inventory_packet(
                            profile.uuid,
                            registration.id(),
                            inventory,
                            id,
                            view.to_vec(),
                            can_interact,
                        )
                        .await;
                    item_response(result, &state, inventory, &mut writer).await?;
                    continue;
                }
                inventory_response(
                    inventory
                        .apply_inbound_packet(id, packet, body_offset, policy)
                        .await,
                    inventory,
                    &mut writer,
                )
                .await?;
                if let Some(pending) = &meal
                    && pending.hand == zerqon_inventory::Hand::Main
                    && !inventory
                        .food_in_hand(pending.hand)?
                        .is_some_and(|(slot, stack, _)| {
                            slot == pending.slot && stack == pending.stack
                        })
                {
                    meal = None;
                    state
                        .players
                        .set_use_flags(profile.uuid, registration.id(), 0)?;
                }
            }
            46 => {
                if !view.is_empty() {
                    return Err("invalid punch packet".into());
                }
                if can_interact {
                    state.players.swing(
                        profile.uuid,
                        registration.id(),
                        zerqon_inventory::Hand::Main,
                        true,
                    )?;
                    // The same click has already been told as a hit on a block or entity.
                    let known = last_hit
                        .is_some_and(|hit: Instant| hit.elapsed() < Duration::from_millis(300));
                    if !known && play.mining.is_none() {
                        output
                            .wait(
                                &mut play,
                                state.paper_air_click(
                                    profile.uuid,
                                    registration.id(),
                                    ("left_click_air", zerqon_inventory::Hand::Main),
                                    None,
                                ),
                            )
                            .await??;
                    }
                }
            }
            67 => {
                let hand = match get_varint(&mut view)? {
                    0 => zerqon_inventory::Hand::Main,
                    1 => zerqon_inventory::Hand::Off,
                    _ => return Err("invalid use-item hand".into()),
                };
                let sequence = get_varint(&mut view)?;
                let yaw = f32::from_be_bytes(take(&mut view, 4)?.try_into()?);
                let pitch = f32::from_be_bytes(take(&mut view, 4)?.try_into()?);
                if sequence < 0 || !view.is_empty() || !yaw.is_finite() || !pitch.is_finite() {
                    return Err("invalid use-item packet".into());
                }
                if drawing.is_some() || emptying.is_some() {
                    play.inventory_count += 1;
                    block_response(
                        &state,
                        profile.uuid,
                        registration.id(),
                        sequence as u32,
                        Ok(()),
                    )?;
                    continue;
                }
                if can_interact
                    && meal.is_none()
                    && play.inventory_count < 64
                    && (state
                        .players
                        .shield_raised(profile.uuid, registration.id())?
                        || state
                            .players
                            .raise_shield(profile.uuid, registration.id(), hand)?)
                {
                    play.inventory_count += 1;
                    block_response(
                        &state,
                        profile.uuid,
                        registration.id(),
                        sequence as u32,
                        Ok(()),
                    )?;
                    continue;
                }
                play.inventory_count += 1;
                if can_interact
                    && play.inventory_count <= 64
                    && inventory.held_stack(hand)?.is_some()
                    && output
                        .wait(
                            &mut play,
                            state.paper_air_click(
                                profile.uuid,
                                registration.id(),
                                ("right_click_air", hand),
                                Some([yaw, pitch]),
                            ),
                        )
                        .await??
                        == Click::Refused
                {
                    let refused = Err("A plugin refused this interaction".into());
                    item_response(refused, &state, inventory, &mut writer).await?;
                    block_response(
                        &state,
                        profile.uuid,
                        registration.id(),
                        sequence as u32,
                        Ok(()),
                    )?;
                    continue;
                }
                if can_interact
                    && play.inventory_count <= 64
                    && meal.is_none()
                    && state.has_subscriber(Subscription::BlockInteract)
                    && let Some(stack) = inventory.held_stack(hand)?
                    && let item = inventory.item_key(&stack)?
                    && (matches!(
                        item.as_str(),
                        "minecraft:bucket"
                            | "minecraft:water_bucket"
                            | "minecraft:lava_bucket"
                            | "minecraft:sulfur_cube_bucket"
                    ) || zerqon_entities::MobKind::from_spawn_egg(&item).is_some())
                {
                    let allowed = output
                        .wait(
                            &mut play,
                            state.aimed_use_allowed(
                                profile.uuid,
                                registration.id(),
                                [yaw, pitch],
                                item,
                            ),
                        )
                        .await??;
                    if !allowed {
                        let refused = Err("A plugin refused this interaction".into());
                        item_response(refused, &state, inventory, &mut writer).await?;
                        block_response(
                            &state,
                            profile.uuid,
                            registration.id(),
                            sequence as u32,
                            Ok(()),
                        )?;
                        continue;
                    }
                }
                if can_interact
                    && play.inventory_count <= 64
                    && let Some(stack) = inventory.held_stack(hand)?
                    && inventory.item_key(&stack)? == "minecraft:written_book"
                {
                    state.open_written_book(profile.uuid, hand, &stack)?;
                    block_response(
                        &state,
                        profile.uuid,
                        registration.id(),
                        sequence as u32,
                        Ok(()),
                    )?;
                    continue;
                }
                if can_interact
                    && play.inventory_count <= 64
                    && meal.is_none()
                    && let Some(stack) = inventory.held_stack(hand)?
                    && inventory.item_key(&stack)? == "minecraft:firework_rocket"
                    && let Some(mobs) = state.mobs_in(dimension)
                {
                    let result = if last_rocket_use == Some(sequence as u32)
                        || !state.players.gliding(profile.uuid)?
                    {
                        Ok(())
                    } else {
                        last_rocket_use = Some(sequence as u32);
                        let launched = output
                            .wait(
                                &mut play,
                                mobs.launch_firework(
                                    (profile.uuid, registration.id()),
                                    inventory,
                                    hand,
                                    stack,
                                    None,
                                    state.properties.pvp,
                                ),
                            )
                            .await?;
                        if matches!(launched, Ok(true)) {
                            state
                                .players
                                .swing(profile.uuid, registration.id(), hand, false)?;
                        }
                        launched.map(|_| ())
                    };
                    block_response(
                        &state,
                        profile.uuid,
                        registration.id(),
                        sequence as u32,
                        result,
                    )?;
                    continue;
                }
                if can_interact
                    && play.inventory_count <= 64
                    && meal.is_none()
                    && !state
                        .players
                        .shield_raised(profile.uuid, registration.id())?
                    && let Some(draw) = inventory.draw_weapon(
                        hand,
                        state.tick.load(std::sync::atomic::Ordering::Acquire),
                        [yaw, pitch],
                    )?
                {
                    if draw.loaded() {
                        let result = output
                            .wait(&mut play, draw.finish(&state, inventory))
                            .await?;
                        item_response(result, &state, inventory, &mut writer).await?;
                    } else {
                        let flags = if hand == zerqon_inventory::Hand::Main {
                            1
                        } else {
                            3
                        };
                        state
                            .players
                            .set_use_flags(profile.uuid, registration.id(), flags)?;
                        drawing = Some(draw);
                        meal_clock.reset();
                    }
                    block_response(
                        &state,
                        profile.uuid,
                        registration.id(),
                        sequence as u32,
                        Ok(()),
                    )?;
                    continue;
                }
                if can_interact
                    && play.inventory_count <= 64
                    && meal.is_none()
                    && let Some(stack) = inventory.held_stack(hand)?
                    && let Some(kind) =
                        crate::players::throwables::Kind::from_key(&inventory.item_key(&stack)?)
                {
                    let tick = state.tick.load(std::sync::atomic::Ordering::Acquire);
                    let (group, delay) = kind.cooldown();
                    let framed = kind == crate::players::throwables::Kind::Eye
                        && frame_click.is_some_and(|click| tick <= click + 2);
                    if tick >= throw_cooldowns[group] && !framed {
                        let launched = output
                            .wait(
                                &mut play,
                                state.throwables.launch(
                                    &state,
                                    inventory,
                                    (profile.uuid, registration.id()),
                                    hand,
                                    stack,
                                    [yaw, pitch],
                                ),
                            )
                            .await?;
                        if matches!(launched, Ok(true)) {
                            throw_cooldowns[group] = tick.saturating_add(delay);
                            state
                                .players
                                .swing(profile.uuid, registration.id(), hand, false)?;
                        } else if let Err(error) = launched {
                            item_response(Err(error), &state, inventory, &mut writer).await?;
                        }
                    }
                    block_response(
                        &state,
                        profile.uuid,
                        registration.id(),
                        sequence as u32,
                        Ok(()),
                    )?;
                    continue;
                }
                if can_interact
                    && play.inventory_count <= 64
                    && meal.is_none()
                    && let Some(stack) = inventory.held_stack(hand)?
                    && inventory.item_key(&stack)? == "minecraft:glass_bottle"
                {
                    let actor = (profile.uuid, registration.id());
                    let result = output
                        .wait(
                            &mut play,
                            state.fill_bottle(actor, inventory, hand, [yaw, pitch]),
                        )
                        .await?;
                    if matches!(result, Ok(true)) {
                        state
                            .players
                            .swing(profile.uuid, registration.id(), hand, false)?;
                    }
                    item_response(result.map(|_| ()), &state, inventory, &mut writer).await?;
                    block_response(
                        &state,
                        profile.uuid,
                        registration.id(),
                        sequence as u32,
                        Ok(()),
                    )?;
                    continue;
                }
                if can_interact
                    && play.inventory_count <= 64
                    && meal.is_none()
                    && let Some(stack) = inventory.held_stack(hand)?
                    && zerqon_entities::MobKind::from_spawn_egg(&inventory.item_key(&stack)?)
                        .is_some()
                    && let Some(mobs) = state.mobs_in(dimension)
                {
                    let result = if last_egg_use == Some(sequence as u32) {
                        Ok(false)
                    } else {
                        last_egg_use = Some(sequence as u32);
                        output
                            .wait(
                                &mut play,
                                mobs.use_spawn_egg(
                                    (profile.uuid, registration.id()),
                                    hand,
                                    inventory,
                                    crate::mobs::EggTarget::Liquid([yaw, pitch]),
                                ),
                            )
                            .await?
                    };
                    if matches!(result, Ok(true)) {
                        state
                            .players
                            .swing(profile.uuid, registration.id(), hand, false)?;
                    }
                    block_response(
                        &state,
                        profile.uuid,
                        registration.id(),
                        sequence as u32,
                        result.map(|_| ()),
                    )?;
                    continue;
                }
                if can_interact
                    && play.inventory_count <= 64
                    && meal.is_none()
                    && state.holds_vehicle(inventory, hand, true)?
                {
                    let actor = (profile.uuid, registration.id());
                    let result = output
                        .wait(
                            &mut play,
                            state.place_boat(actor, inventory, hand, [yaw, pitch]),
                        )
                        .await?;
                    if matches!(result, Ok(true)) {
                        state
                            .players
                            .swing(profile.uuid, registration.id(), hand, false)?;
                    }
                    block_response(
                        &state,
                        profile.uuid,
                        registration.id(),
                        sequence as u32,
                        result.map(|_| ()),
                    )?;
                    continue;
                }
                if can_interact
                    && play.inventory_count <= 64
                    && meal.is_none()
                    && let Some(stack) = inventory.held_stack(hand)?
                    && inventory.item_key(&stack)? == "minecraft:sulfur_cube_bucket"
                    && let Some(mobs) = state.mobs_in(dimension)
                {
                    let result = if last_bucket_use == Some(sequence) {
                        Ok(())
                    } else {
                        last_bucket_use = Some(sequence);
                        let result = output
                            .wait(
                                &mut play,
                                mobs.release_bucket(
                                    profile.uuid,
                                    registration.id(),
                                    hand,
                                    inventory,
                                    [yaw, pitch],
                                ),
                            )
                            .await?;
                        if matches!(result, Ok(true)) {
                            state
                                .players
                                .swing(profile.uuid, registration.id(), hand, false)?;
                        }
                        result.map(|_| ())
                    };
                    block_response(
                        &state,
                        profile.uuid,
                        registration.id(),
                        sequence as u32,
                        result,
                    )?;
                    continue;
                }
                if can_interact
                    && play.inventory_count <= 64
                    && meal.is_none()
                    && let Some(rod) = inventory.fishing_rod(hand)?
                {
                    let result = output
                        .wait(
                            &mut play,
                            state.fishing.use_rod(
                                &state,
                                (profile.uuid, registration.id()),
                                inventory,
                                rod,
                                [yaw, pitch],
                            ),
                        )
                        .await?;
                    if result.is_ok() {
                        state
                            .players
                            .swing(profile.uuid, registration.id(), hand, false)?;
                    }
                    block_response(
                        &state,
                        profile.uuid,
                        registration.id(),
                        sequence as u32,
                        result,
                    )?;
                    continue;
                }
                if can_interact
                    && play.inventory_count <= 64
                    && meal.is_none()
                    && inventory.armor_in_hand(hand)?
                    && let Some(inventories) = &state.inventories
                {
                    if let Some(sound) = inventories
                        .equip(profile.uuid, registration.id(), hand)
                        .await?
                        && let Some(packet) = crate::entity_packets::sound_entity(
                            &sound,
                            7,
                            registration.id(),
                            1.0,
                            1.0,
                            Uuid::new_v4().as_u128() as i64,
                        )
                    {
                        state
                            .players
                            .broadcast_in(state.dimension_of(profile.uuid), packet.into())?;
                    }
                    block_response(
                        &state,
                        profile.uuid,
                        registration.id(),
                        sequence as u32,
                        Ok(()),
                    )?;
                    continue;
                }
                if can_interact
                    && play.inventory_count <= 64
                    && meal.is_none()
                    && let Some(item) = inventory.held_stack(hand)?
                    && matches!(
                        inventory.item_key(&item)?.as_str(),
                        "minecraft:bucket"
                            | "minecraft:water_bucket"
                            | "minecraft:lava_bucket"
                            | "minecraft:lily_pad"
                            | "minecraft:frogspawn"
                    )
                {
                    let result = output
                        .wait(
                            &mut play,
                            edit(BlockInteraction::Bucket {
                                hand,
                                rotation: [yaw, pitch],
                                item,
                            }),
                        )
                        .await?;
                    block_response(
                        &state,
                        profile.uuid,
                        registration.id(),
                        sequence as u32,
                        result,
                    )?;
                    continue;
                }
                if can_interact
                    && play.inventory_count <= 64
                    && meal.is_none()
                    && inventory.held_bundle(hand)?
                {
                    let main = hand == zerqon_inventory::Hand::Main;
                    state.players.set_use_flags(
                        profile.uuid,
                        registration.id(),
                        if main { 1 } else { 3 },
                    )?;
                    emptying = Some(Emptying {
                        hand,
                        started: state.tick.load(std::sync::atomic::Ordering::Acquire),
                        dropped: 0,
                    });
                    meal_clock.reset_immediately();
                }
                if can_interact
                    && play.inventory_count <= 64
                    && meal.is_none()
                    && let Some((slot, stack, food)) = inventory.food_in_hand(hand)?
                {
                    let mode = inventory.modes()?.0;
                    let location = state
                        .players
                        .saved_location(profile.uuid, registration.id())?;
                    let tick = state.tick.load(std::sync::atomic::Ordering::Acquire);
                    let rested = tick >= throw_cooldowns[3] || !state.scatters(&stack);
                    if rested
                        && (location.hunger.level < 20
                            || food.always_edible
                            || mode == crate::game_mode::GameMode::Creative)
                    {
                        let finish_tick = state
                            .tick
                            .load(std::sync::atomic::Ordering::Acquire)
                            .saturating_add(u64::from(food.ticks));
                        state.players.set_use_flags(
                            profile.uuid,
                            registration.id(),
                            if hand == zerqon_inventory::Hand::Main {
                                1
                            } else {
                                3
                            },
                        )?;
                        meal = Some(Meal {
                            hand,
                            stack,
                            slot,
                            finish_tick,
                            mode,
                        });
                        meal_clock.reset();
                    }
                }
                block_response(
                    &state,
                    profile.uuid,
                    registration.id(),
                    sequence as u32,
                    Ok(()),
                )?;
            }
            66 => {
                let request = zerqon_inventory::decode_use_on(view)?;
                let sequence = request.sequence;
                play.inventory_count += 1;
                let reachable = play.inventory_count <= 64
                    && can_interact
                    && play.loaded.contains(&(
                        request.block.x.div_euclid(16),
                        request.block.z.div_euclid(16),
                    ));
                if reachable && state.is_portal_frame(dimension, request.block)? {
                    frame_click = Some(state.tick.load(std::sync::atomic::Ordering::Acquire));
                }
                if reachable && state.spawn_protects(profile.uuid, dimension, request.block)? {
                    let refused = Err("The spawn is protected".into());
                    item_response(refused, &state, inventory, &mut writer).await?;
                    block_response(&state, profile.uuid, registration.id(), sequence, Ok(()))?;
                    continue;
                }
                if reachable
                    && output
                        .wait(
                            &mut play,
                            state.paper_click(
                                profile.uuid,
                                registration.id(),
                                Clicked::use_on(&request),
                            ),
                        )
                        .await??
                        == Click::Refused
                {
                    let refused = Err("A plugin refused this interaction".into());
                    item_response(refused, &state, inventory, &mut writer).await?;
                    block_response(&state, profile.uuid, registration.id(), sequence, Ok(()))?;
                    continue;
                }
                if reachable && state.has_subscriber(Subscription::BlockInteract) {
                    let item = inventory
                        .held_stack(request.hand)?
                        .map(|stack| inventory.item_key(&stack))
                        .transpose()?;
                    let block = [request.block.x, request.block.y, request.block.z];
                    let allowed = output
                        .wait(
                            &mut play,
                            state.interaction_allowed(profile.uuid, registration.id(), block, item),
                        )
                        .await??;
                    if !allowed {
                        // The client already removed the item it tried to place.
                        let refused = Err("A plugin refused this interaction".into());
                        item_response(refused, &state, inventory, &mut writer).await?;
                        block_response(&state, profile.uuid, registration.id(), sequence, Ok(()))?;
                        continue;
                    }
                }
                let result = if play.inventory_count > 64 {
                    Err("Block interactions are rate limited".into())
                } else if !can_interact {
                    Err("Wait for teleport confirmation".into())
                } else if !reachable {
                    Err("Block is outside the loaded terrain".into())
                } else if mode.builds()
                    && let Some(stack) = inventory.held_stack(request.hand)?
                    && inventory.item_key(&stack)? == "minecraft:firework_rocket"
                    && let Some(mobs) = state.mobs_in(dimension)
                {
                    // While gliding the client follows the block click with
                    // UseItem. Only that packet may consume a boost rocket.
                    if last_rocket_use == Some(sequence)
                        || meal.is_some()
                        || drawing.is_some()
                        || state.players.gliding(profile.uuid)?
                        || state
                            .players
                            .shield_raised(profile.uuid, registration.id())?
                    {
                        Ok(())
                    } else {
                        last_rocket_use = Some(sequence);
                        let hand = request.hand;
                        match output
                            .wait(
                                &mut play,
                                mobs.launch_firework(
                                    (profile.uuid, registration.id()),
                                    inventory,
                                    hand,
                                    stack,
                                    Some(request.clone()),
                                    state.properties.pvp,
                                ),
                            )
                            .await?
                        {
                            Ok(true) => {
                                state.players.swing(
                                    profile.uuid,
                                    registration.id(),
                                    hand,
                                    false,
                                )?;
                                Ok(())
                            }
                            Ok(false) => {
                                output
                                    .wait(&mut play, edit(BlockInteraction::Place(request)))
                                    .await?
                            }
                            Err(error) => Err(error),
                        }
                    }
                } else if mode.builds() && state.holds_vehicle(inventory, request.hand, false)? {
                    let hand = request.hand;
                    let at = [request.block.x, request.block.y, request.block.z];
                    let actor = (profile.uuid, registration.id());
                    match output
                        .wait(&mut play, state.place_cart(actor, inventory, hand, at))
                        .await?
                    {
                        Ok(true) => {
                            state
                                .players
                                .swing(profile.uuid, registration.id(), hand, false)?;
                            Ok(())
                        }
                        Ok(false) => {
                            output
                                .wait(&mut play, edit(BlockInteraction::Place(request)))
                                .await?
                        }
                        Err(error) => Err(error),
                    }
                } else if mode.builds() && state.holds_prop(inventory, request.hand)? {
                    let actor = (profile.uuid, registration.id());
                    match output
                        .wait(&mut play, state.place_prop(actor, inventory, &request))
                        .await?
                    {
                        Ok(true) => {
                            let hand = request.hand;
                            state
                                .players
                                .swing(profile.uuid, registration.id(), hand, false)?;
                            Ok(())
                        }
                        Ok(false) => {
                            output
                                .wait(&mut play, edit(BlockInteraction::Place(request)))
                                .await?
                        }
                        Err(error) => Err(error),
                    }
                } else if mode.builds()
                    && let Some(stack) = inventory.held_stack(request.hand)?
                    && zerqon_entities::MobKind::from_spawn_egg(&inventory.item_key(&stack)?)
                        .is_some()
                    && let Some(mobs) = state.mobs_in(dimension)
                {
                    if last_egg_use == Some(sequence) || meal.is_some() || drawing.is_some() {
                        Ok(())
                    } else {
                        last_egg_use = Some(sequence);
                        let hand = request.hand;
                        match output
                            .wait(
                                &mut play,
                                mobs.use_egg_on(
                                    (profile.uuid, registration.id()),
                                    inventory,
                                    &request,
                                ),
                            )
                            .await?
                        {
                            Ok(true) => {
                                state.players.swing(
                                    profile.uuid,
                                    registration.id(),
                                    hand,
                                    false,
                                )?;
                                Ok(())
                            }
                            Ok(false) => {
                                output
                                    .wait(&mut play, edit(BlockInteraction::Place(request)))
                                    .await?
                            }
                            Err(error) => Err(error),
                        }
                    }
                } else {
                    output
                        .wait(&mut play, edit(BlockInteraction::Place(request)))
                        .await?
                };
                block_response(&state, profile.uuid, registration.id(), sequence, result)?;
            }
            1 => {
                last_hit = Some(Instant::now());
                let target = get_varint(&mut view)?;
                if target <= 0 || !view.is_empty() {
                    return Err("invalid attack packet".into());
                }
                if spectator {
                    state.watch_id(profile.uuid, target)?;
                    continue;
                }
                if can_interact
                    && drawing.is_none()
                    && !state
                        .players
                        .shield_raised(profile.uuid, registration.id())?
                {
                    let damage = state
                        .players
                        .attribute(profile.uuid, crate::attributes::ATTACK_DAMAGE)?;
                    if !output
                        .wait(
                            &mut play,
                            state.paper_attack_allowed(profile.uuid, target, damage as f32),
                        )
                        .await??
                    {
                        continue;
                    }
                    // Eating commits the item, health and absorption together
                    // under the writer. A concurrent hit must fall entirely
                    // before or after that commit, never inside it.
                    let combat_guard = state.gameplay.read().await;
                    state.players.swing(
                        profile.uuid,
                        registration.id(),
                        zerqon_inventory::Hand::Main,
                        false,
                    )?;
                    let terrain = crate::mobs::ChunkView::new(
                        world.nearby_chunks(play.position.0, play.position.2)?,
                        Arc::clone(state.blocks.as_ref().ok_or("block catalog unavailable")?),
                    );
                    let pvp = state.properties.pvp
                        && state
                            .players
                            .rules
                            .enabled(crate::runtime::rules::Rule::Pvp);
                    let pvp_hit = state.players.attack_player(
                        (profile.uuid, registration.id()),
                        target,
                        pvp && !state.players.allies(profile.uuid, target),
                        &terrain,
                    )?;
                    // Mob combat and wear acquire their own gameplay readers.
                    drop(combat_guard);
                    let struck = match pvp_hit {
                        Some(landed) => Some(landed),
                        None => {
                            let actor = (profile.uuid, registration.id());
                            match state.hit_vehicle(actor, target, &terrain).await? {
                                None => state.hit_prop(actor, target, &terrain).await?,
                                struck => struck,
                            }
                        }
                    };
                    let landed = match struck {
                        Some(landed) => landed,
                        None => match state.mobs_in(state.dimension_of(profile.uuid)) {
                            Some(mobs) => {
                                mobs.attack(profile.uuid, registration.id(), target, terrain, pvp)
                                    .await?
                            }
                            None => false,
                        },
                    };
                    if landed && let Some(inventories) = &state.inventories {
                        inventories
                            .wear_weapon(profile.uuid, registration.id())
                            .await?;
                    }
                }
            }
            5 => {
                let wanted = get_varint(&mut view)?;
                if !view.is_empty() {
                    return Err("invalid game mode request".into());
                }
                // The menu of F3+F4 does the same as the command.
                let line = format!("gamemode {wanted}");
                let source = crate::runtime::CommandSource::Player {
                    uuid: profile.uuid,
                    session_id: registration.id(),
                    name: &profile.name,
                };
                let lines = output
                    .wait(&mut play, state.command(source, &line))
                    .await?
                    .unwrap_or_else(|error| vec![error.to_string()]);
                for line in lines {
                    writer.send(&packets::system_chat(&line)).await?;
                }
            }
            64 => {
                let target = Uuid::from_bytes(take(&mut view, 16)?.try_into()?);
                if !view.is_empty() {
                    return Err("invalid spectator teleport".into());
                }
                state.jump_to(profile.uuid, target)?;
            }
            0 => {
                let acknowledgement = zerqon_protocol::decode_teleport_ack(view)?;
                if acknowledgement.id > play.teleport_id {
                    return Err("invalid teleport acknowledgement".into());
                }
                if acknowledgement.id == play.teleport_id && !play.teleport_confirmed {
                    play.teleport_confirmed = true;
                    play.last_ack_sequence = sequence;
                }
            }
            28 => {
                let received = zerqon_protocol::decode_keepalive(view)?;
                if !play
                    .outstanding
                    .is_some_and(|(expected, _)| expected == received)
                {
                    return Err("invalid keepalive response".into());
                }
                if let Some((_, sent)) = play.outstanding {
                    registration.latency(sent.elapsed().as_millis().min(i32::MAX as u128) as i32)?;
                }
                play.outstanding = None;
            }
            9 => {
                let message = zerqon_protocol::decode_chat(view)?;
                let message = match crate::chat::validate(message) {
                    Ok(message) => message,
                    Err("Empty chat message") => continue,
                    Err(reason) => {
                        kick(&mut writer, &profile.name, reason).await?;
                        return Ok(());
                    }
                };
                if play.chat.record(std::time::Instant::now()) && !state.is_operator(profile.uuid) {
                    kick(&mut writer, &profile.name, "Kicked for spamming").await?;
                    return Ok(());
                }
                if !output
                    .wait(
                        &mut play,
                        state.chat_allowed(profile.uuid, registration.id(), &profile.name, message),
                    )
                    .await?
                {
                    continue;
                }
                let line = crate::chat::player_line(&profile.name, message);
                tracing::info!("[Chat] {line}");
                let packet = match state.players.board()?.decorated(&profile.name) {
                    Some(name) => crate::rich_text::system_chat(
                        &serde_json::json!(
                            {"text": "<", "extra": [name, format!("> {message}")]}
                        ),
                        false,
                    )?,
                    None => packets::system_chat(&line),
                };
                state.players.broadcast(packet.into())?;
            }
            7 | 8 => {
                let input = zerqon_protocol::decode_command(view, id == 8)?;
                if crate::chat::messaging_command(input)
                    && play.chat.record(std::time::Instant::now())
                    && !state.is_operator(profile.uuid)
                {
                    kick(&mut writer, &profile.name, "Kicked for spamming").await?;
                    return Ok(());
                }
                if input.trim() == "tpsbar" {
                    play.show_bar = !play.show_bar;
                    if play.show_bar {
                        let (title, progress) = tpsbar_metrics(&state);
                        writer
                            .send(&packets::bossbar_add(play.bar, &title, progress))
                            .await?;
                    } else {
                        writer.send(&packets::bossbar_remove(play.bar)).await?;
                    }
                } else {
                    command = Some(session.start_command(packet)?);
                }
            }
            30 | 31 => {
                let x = f64::from_be_bytes(take(&mut view, 8)?.try_into()?);
                let y = f64::from_be_bytes(take(&mut view, 8)?.try_into()?);
                let z = f64::from_be_bytes(take(&mut view, 8)?.try_into()?);
                let next_rotation = if id == 31 {
                    (
                        f32::from_be_bytes(take(&mut view, 4)?.try_into()?),
                        f32::from_be_bytes(take(&mut view, 4)?.try_into()?),
                    )
                } else {
                    play.rotation
                };
                let flags = take(&mut view, 1)?[0];
                let next = Position {
                    xyz: [x, y, z],
                    yaw: next_rotation.0,
                    pitch: next_rotation.1,
                    on_ground: flags & 1 != 0,
                };
                if !view.is_empty() || !world_view::valid_position(next) {
                    return Err("invalid movement packet".into());
                }
                if can_interact && ride_along(registration, &mut play, next)? {
                    continue;
                }
                if can_interact {
                    let current = [play.position.0, play.position.1, play.position.2];
                    let outside = world.existing_only()
                        && !world_view::can_move(current, next.xyz, &play.loaded, &play.desired);
                    if outside
                        || crate::movement::too_fast(
                            current,
                            next.xyz,
                            state.settings.moved_too_quickly_multiplier,
                        )
                    {
                        play.motion.reset();
                        play.teleport_id = play
                            .teleport_id
                            .checked_add(1)
                            .ok_or("teleport identifier exhausted")?;
                        play.teleport_confirmed = false;
                        writer
                            .send(&packets::position_rotated(
                                play.teleport_id,
                                [play.position.0, play.position.1, play.position.2],
                                [play.rotation.0, play.rotation.1],
                            ))
                            .await?;
                        if outside && !play.boundary_notice {
                            writer
                                .send(&packets::system_chat(
                                    "This area is outside the available imported terrain.",
                                ))
                                .await?;
                            play.boundary_notice = true;
                        }
                    } else {
                        if verify_motion(
                            &state, world, &mut play, profile, inventory, current, next,
                        )
                        .await?
                        {
                            kick(
                                &mut writer,
                                &profile.name,
                                "Flying is not enabled on this server",
                            )
                            .await?;
                            return Ok(());
                        }
                        if let Ok(_gameplay) = state.gameplay.try_read() {
                            registration.move_to(next)?;
                        } else {
                            output
                                .wait(&mut play, async {
                                    let _gameplay = state.gameplay.read().await;
                                    registration.move_to(next)
                                })
                                .await??;
                        }
                        play.position = (x, y, z);
                        play.rotation = next_rotation;
                        if next.on_ground
                            && (current[1] != next.xyz[1]
                                || current.map(f64::floor) != next.xyz.map(f64::floor))
                        {
                            output
                                .wait(&mut play, state.step_on_ore(world, next.xyz))
                                .await??;
                        }
                        if let Some((to, arrival)) =
                            portal_check(&state, world, dimension, &mut play, &mut output).await?
                            && let Some(target) = state.world_in(to)
                        {
                            if to == dimension {
                                // A gateway leads to another place of the same world.
                                state.players.teleport_in(profile.uuid, None, arrival)?;
                                continue;
                            }
                            leave_dimension(&state, profile.uuid, registration.id(), inventory)
                                .await;
                            let location = state
                                .players
                                .saved_location(profile.uuid, registration.id())?;
                            let before_change = {
                                let _gameplay = state.gameplay.write().await;
                                state.players.change_dimension(
                                    profile.uuid,
                                    registration.id(),
                                    to,
                                    arrival,
                                    output.outbound,
                                )?
                            };
                            output.finish_previous_dimension(before_change).await?;
                            tracing::info!(player = %profile.name, from = dimension.key(), to = to.key(), "Player changed dimension");
                            dimension = to;
                            world = target;
                            arrive(
                                &state,
                                &mut writer,
                                inventory,
                                &mut play,
                                &chunk_sender,
                                dimension,
                                arrival,
                                Some((
                                    location.health,
                                    i32::from(location.hunger.level),
                                    location.hunger.saturation,
                                )),
                            )
                            .await?;
                            play.portal = PortalTimer::default();
                        }
                    }
                }
            }
            32 | 33 => {
                let next_rotation = if id == 32 {
                    (
                        f32::from_be_bytes(take(&mut view, 4)?.try_into()?),
                        f32::from_be_bytes(take(&mut view, 4)?.try_into()?),
                    )
                } else {
                    play.rotation
                };
                let flags = take(&mut view, 1)?[0];
                let next = Position {
                    xyz: [play.position.0, play.position.1, play.position.2],
                    yaw: next_rotation.0,
                    pitch: next_rotation.1,
                    on_ground: flags & 1 != 0,
                };
                if !view.is_empty() || !world_view::valid_position(next) {
                    return Err("invalid movement packet".into());
                }
                if can_interact && ride_along(registration, &mut play, next)? {
                    continue;
                }
                if can_interact {
                    if verify_motion(&state, world, &mut play, profile, inventory, next.xyz, next)
                        .await?
                    {
                        kick(
                            &mut writer,
                            &profile.name,
                            "Flying is not enabled on this server",
                        )
                        .await?;
                        return Ok(());
                    }
                    let _gameplay = state.gameplay.read().await;
                    registration.move_to(next)?;
                    play.rotation = next_rotation;
                }
            }
            41 => {
                use zerqon_inventory::PlayerAction;
                let request = zerqon_inventory::decode_player_action(view)?;
                let action = request.action;
                if matches!(
                    action,
                    PlayerAction::ReleaseUseItem
                        | PlayerAction::DropAllItems
                        | PlayerAction::DropItem
                        | PlayerAction::SwapItemWithOffhand
                ) && emptying.take().is_some()
                {
                    state
                        .players
                        .set_use_flags(profile.uuid, registration.id(), 0)?;
                }
                if action == PlayerAction::ReleaseUseItem
                    && let Some(draw) = drawing.take()
                {
                    state
                        .players
                        .set_use_flags(profile.uuid, registration.id(), 0)?;
                    if can_interact {
                        let result = output
                            .wait(&mut play, draw.finish(&state, inventory))
                            .await?;
                        item_response(result, &state, inventory, &mut writer).await?;
                    }
                    block_response(
                        &state,
                        profile.uuid,
                        registration.id(),
                        request.sequence,
                        Ok(()),
                    )?;
                    continue;
                }
                if matches!(
                    action,
                    PlayerAction::DropAllItems
                        | PlayerAction::DropItem
                        | PlayerAction::SwapItemWithOffhand
                ) && drawing.take().is_some()
                {
                    state
                        .players
                        .set_use_flags(profile.uuid, registration.id(), 0)?;
                }
                if action == PlayerAction::ReleaseUseItem
                    && state
                        .players
                        .release_shield(profile.uuid, registration.id())?
                {
                    block_response(
                        &state,
                        profile.uuid,
                        registration.id(),
                        request.sequence,
                        Ok(()),
                    )?;
                    continue;
                }
                if action == PlayerAction::ReleaseUseItem
                    && let Some(pending) = meal.take()
                {
                    if can_interact
                        && inventory.modes()?.0 == pending.mode
                        && state.tick.load(std::sync::atomic::Ordering::Acquire)
                            >= pending.finish_tick
                    {
                        let rest =
                            state.rest_after(profile.uuid, registration.id(), &pending.stack)?;
                        throw_cooldowns[3] = throw_cooldowns[3].max(rest);
                        let result = state
                            .finish_eating(
                                profile.uuid,
                                registration.id(),
                                inventory,
                                pending.hand,
                                pending.stack,
                                pending.slot,
                            )
                            .await;
                        item_response(result, &state, inventory, &mut writer).await?;
                    }
                    state
                        .players
                        .set_use_flags(profile.uuid, registration.id(), 0)?;
                    block_response(
                        &state,
                        profile.uuid,
                        registration.id(),
                        request.sequence,
                        Ok(()),
                    )?;
                    continue;
                }
                if action == PlayerAction::ReleaseUseItem {
                    // A crossbow can finish charging before the release arrives.
                    block_response(
                        &state,
                        profile.uuid,
                        registration.id(),
                        request.sequence,
                        Ok(()),
                    )?;
                    continue;
                }
                if matches!(
                    action,
                    PlayerAction::DropAllItems
                        | PlayerAction::DropItem
                        | PlayerAction::SwapItemWithOffhand
                ) {
                    play.inventory_count += 1;
                    if play.inventory_count <= 64 {
                        if action != PlayerAction::SwapItemWithOffhand {
                            let all = action == PlayerAction::DropAllItems;
                            let held = inventory.held_stack(zerqon_inventory::Hand::Main)?;
                            let allowed = output
                                .wait(
                                    &mut play,
                                    state.paper_drop_allowed(
                                        profile.uuid,
                                        registration.id(),
                                        &held,
                                        all,
                                    ),
                                )
                                .await??;
                            let result = if !allowed {
                                Err("A plugin refused to drop this item".into())
                            } else if can_interact {
                                state
                                    .drop_selected(profile.uuid, registration.id(), inventory, all)
                                    .await
                            } else {
                                Err("Wait for teleport confirmation before dropping items".into())
                            };
                            item_response(result, &state, inventory, &mut writer).await?;
                            continue;
                        }
                        let result = if action == PlayerAction::SwapItemWithOffhand {
                            inventory
                                .swap_offhand(zerqon_inventory::InventoryPolicy {
                                    creative: true,
                                    can_interact,
                                    allow_drops: false,
                                })
                                .await
                        } else {
                            Err(zerqon_inventory::InventoryError::DroppingUnavailable.into())
                        };
                        inventory_response(result, inventory, &mut writer).await?;
                    } else if play.inventory_count == 65 {
                        inventory_response(
                            Err(crate::player_inventory::InventoryServiceError::RateLimited),
                            inventory,
                            &mut writer,
                        )
                        .await?;
                    }
                } else if matches!(
                    action,
                    PlayerAction::StartDestroyBlock
                        | PlayerAction::ChangeDestroyDirection
                        | PlayerAction::AbortDestroyBlock
                        | PlayerAction::StopDestroyBlock
                ) {
                    let sequence = request.sequence;
                    let target = request.block;
                    last_hit = Some(Instant::now());
                    play.inventory_count += 1;
                    let result = if play.inventory_count > 64 {
                        Err("Block interactions are rate limited".into())
                    } else if !can_interact {
                        Err("Wait for teleport confirmation".into())
                    } else if !play.loaded.contains(&(
                        request.block.x.div_euclid(16),
                        request.block.z.div_euclid(16),
                    )) {
                        Err("Block is outside the loaded terrain".into())
                    } else if (play.position.0 - f64::from(target.x) - 0.5).powi(2)
                        + (play.position.1 + 1.62 - f64::from(target.y) - 0.5).powi(2)
                        + (play.position.2 - f64::from(target.z) - 0.5).powi(2)
                        > state.players.block_reach(profile.uuid)?.powi(2)
                    {
                        play.mining = None;
                        Err("Block is outside interaction range".into())
                    } else if action == PlayerAction::StartDestroyBlock
                        && state.spawn_protects(profile.uuid, dimension, target)?
                    {
                        play.mining = None;
                        Err("The spawn is protected".into())
                    } else if action == PlayerAction::StartDestroyBlock
                        && output
                            .wait(
                                &mut play,
                                state.paper_click(
                                    profile.uuid,
                                    registration.id(),
                                    Clicked::hit(&request),
                                ),
                            )
                            .await??
                            == Click::Refused
                    {
                        play.mining = None;
                        Err("A plugin refused this interaction".into())
                    } else if action == PlayerAction::StartDestroyBlock
                        && inventory.modes()?.0 == crate::game_mode::GameMode::Creative
                    {
                        play.mining = None;
                        output
                            .wait(&mut play, edit(BlockInteraction::Break(request)))
                            .await?
                    } else if action == PlayerAction::StartDestroyBlock {
                        play.mining = None;
                        let position = request.block;
                        let start = async {
                            let chunk = world
                                .chunk(position.x.div_euclid(16), position.z.div_euclid(16))
                                .await?;
                            let expected = chunk
                                .get_block(
                                    position.x.rem_euclid(16) as u8,
                                    position.y,
                                    position.z.rem_euclid(16) as u8,
                                )
                                .ok_or("Invalid mining coordinates")?;
                            let expected = state
                                .hit_ore(world, [position.x, position.y, position.z], expected)
                                .await?;
                            let held = inventory.held_stack(zerqon_inventory::Hand::Main)?;
                            let rules = state.blocks.as_ref().ok_or("Block catalog unavailable")?;
                            if matches!(
                                rules.state(zerqon_blocks::StateId(expected))?.key(),
                                "minecraft:note_block" | "minecraft:dragon_egg"
                            ) {
                                edit(BlockInteraction::Punch(request)).await?;
                            }
                            let mining = inventory.mining_profile(
                                rules.state(zerqon_blocks::StateId(expected))?,
                                &held,
                            )?;
                            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((
                                expected, held, mining,
                            ))
                        }
                        .await;
                        match start {
                            Ok((expected, held, mining)) => {
                                if mining.progress >= 1.0 {
                                    output
                                        .wait(
                                            &mut play,
                                            edit(BlockInteraction::Mined {
                                                request,
                                                expected,
                                                held,
                                                loot: true,
                                            }),
                                        )
                                        .await?
                                } else {
                                    state.dig_started(
                                        profile.uuid,
                                        registration.id(),
                                        [position.x, position.y, position.z],
                                        mining.progress,
                                    )?;
                                    play.mining = Some(MiningAttempt {
                                        block: position,
                                        expected,
                                        held,
                                        started: state
                                            .tick
                                            .load(std::sync::atomic::Ordering::Acquire),
                                    });
                                    Ok(())
                                }
                            }
                            Err(error) => Err(error),
                        }
                    } else if action == PlayerAction::StopDestroyBlock
                        && inventory.modes()?.0 != crate::game_mode::GameMode::Creative
                    {
                        state.dig_stopped(profile.uuid)?;
                        match play.mining.take() {
                            Some(attempt)
                                if attempt.block == request.block
                                    && dug(&state, inventory, &attempt)? =>
                            {
                                output
                                    .wait(
                                        &mut play,
                                        edit(BlockInteraction::Mined {
                                            request,
                                            expected: attempt.expected,
                                            held: attempt.held,
                                            loot: true,
                                        }),
                                    )
                                    .await?
                            }
                            _ => Err("Block mining has not finished".into()),
                        }
                    } else {
                        if action == PlayerAction::AbortDestroyBlock {
                            state.dig_stopped(profile.uuid)?;
                            play.mining = None;
                        }
                        Ok(())
                    };
                    if result.is_err()
                        && world.check_available().is_ok()
                        && let Ok(chunk) = world
                            .chunk(target.x.div_euclid(16), target.z.div_euclid(16))
                            .await
                        && let Some(block) = chunk.get_block(
                            target.x.rem_euclid(16) as u8,
                            target.y,
                            target.z.rem_euclid(16) as u8,
                        )
                    {
                        writer
                            .send(&crate::runtime::block_update(
                                target.x, target.y, target.z, block,
                            ))
                            .await?;
                    }
                    block_response(&state, profile.uuid, registration.id(), sequence, result)?;
                }
            }
            24 => {
                play.inventory_count += 1;
                if can_interact && play.inventory_count <= 64 {
                    let result = output
                        .wait(
                            &mut play,
                            state.book_written(profile.uuid, registration.id(), view),
                        )
                        .await?;
                    item_response(result, &state, inventory, &mut writer).await?;
                }
            }
            62 => {
                output
                    .wait(
                        &mut play,
                        state.sign_written(profile.uuid, registration.id(), view),
                    )
                    .await??;
            }
            22 if state.paper_active() => {
                output
                    .wait(
                        &mut play,
                        state.paper_message(profile.uuid, registration.id(), view),
                    )
                    .await??;
            }
            _ => {}
        }
    }
}

/// The original server accepts a block once seven tenths of it are mined,
/// so that a late packet does not bring the block back.
fn dug(state: &State, inventory: &InventoryHandle, attempt: &MiningAttempt) -> Result<bool> {
    let rules = state.blocks.as_ref().ok_or("Block catalog unavailable")?;
    let block = rules.state(zerqon_blocks::StateId(attempt.expected))?;
    let mining = inventory.mining_profile(block, &attempt.held)?;
    Ok(mining.progress * state.dig_ticks(attempt.started) as f32 >= 0.7)
}

async fn leave_dimension(state: &State, uuid: Uuid, id: i32, inventory: &InventoryHandle) {
    if let Err(error) = state.close_inventory(uuid, id, inventory).await {
        tracing::debug!(%uuid, "Closing menu before dimension change failed: {error}");
    }
}

async fn portal_check(
    state: &State,
    world: &World,
    dimension: Dimension,
    play: &mut PlayState,
    output: &mut GameplayOutput<'_>,
) -> Result<Option<(Dimension, Position)>> {
    let feet = [
        play.position.0.floor() as i32,
        play.position.1.floor() as i32,
        play.position.2.floor() as i32,
    ];
    if play.portal.block != Some(feet) {
        let here = if (zerqon_world::MIN_Y
            ..zerqon_world::MIN_Y + zerqon_world::WORLD_HEIGHT as i32 - 1)
            .contains(&feet[1])
        {
            let blocks = state.blocks.as_ref().ok_or("block catalog unavailable")?;
            let states = match world.cached_portal_states(feet)? {
                Some(states) => states,
                None => {
                    let head = [feet[0], feet[1] + 1, feet[2]];
                    match output
                        .wait(play, world.read_blocks(vec![feet, head]))
                        .await?
                    {
                        Ok(states) => states.try_into().map_err(|_| "incomplete portal read")?,
                        Err(error) => {
                            world.check_available()?;
                            // A worker failure is not an empty block. Forget
                            // the old probe and retry on the next position.
                            tracing::debug!(?feet, %error, "Portal read deferred");
                            play.portal.block = None;
                            play.portal.here = None;
                            return Ok(None);
                        }
                    }
                }
            };
            let mut here = None;
            for id in states {
                let block = blocks.state(zerqon_blocks::StateId(id))?;
                here = here.or_else(|| PortalKind::of_block(block.key()));
            }
            here
        } else {
            None
        };
        play.portal.block = Some(feet);
        if here != play.portal.here {
            if here.is_some() && play.portal.here.is_some() {
                play.portal.blocked = false;
            }
            play.portal.here = here;
            play.portal.since = state.tick.load(std::sync::atomic::Ordering::Acquire);
        }
    }
    let Some(kind) = play.portal.here else {
        play.portal.blocked = false;
        return Ok(None);
    };
    if play.portal.blocked {
        return Ok(None);
    }
    let inventory = output.inventory;
    let (mode, _) = inventory.modes()?;
    let wait =
        if kind == PortalKind::Nether {
            use crate::runtime::rules::Rule;
            if !state.players.rules.enabled(Rule::Nether) {
                return Ok(None);
            }
            u64::try_from(state.players.rules.get(
                if mode == crate::game_mode::GameMode::Creative {
                    Rule::CreativeDelay
                } else {
                    Rule::PortalDelay
                },
            ))
            .unwrap_or(0)
        } else {
            0
        };
    let tick = state.tick.load(std::sync::atomic::Ordering::Acquire);
    if tick.saturating_sub(play.portal.since) < wait {
        return Ok(None);
    }
    play.portal.blocked = true;
    let current = Position {
        xyz: [play.position.0, play.position.1, play.position.2],
        yaw: play.rotation.0,
        pitch: play.rotation.1,
        on_ground: true,
    };
    output
        .wait(play, async {
            let respawn = respawn_point(state, inventory, false).await?;
            let respawn = (respawn.dimension, respawn.position);
            crate::portals::destination(state, dimension, kind, current, respawn).await
        })
        .await?
}

struct Respawn {
    dimension: Dimension,
    position: Position,
    /// The bed or the anchor is gone, blocked or empty.
    lost: bool,
}

/// Where the player comes back. `spend` takes the charge of an anchor.
async fn respawn_point(state: &State, inventory: &InventoryHandle, spend: bool) -> Result<Respawn> {
    let (Some(place), Some(rules)) = (inventory.respawn_place()?, &state.blocks) else {
        return Ok(Respawn {
            dimension: Dimension::Overworld,
            position: state.world_spawn().await?,
            lost: false,
        });
    };
    let lost = Respawn {
        dimension: Dimension::Overworld,
        position: state.world_spawn().await?,
        lost: true,
    };
    let Some(world) = state.world_in(place.dimension) else {
        return Ok(lost);
    };
    let found = if place.forced {
        let [x, y, z] = place.position.map(f64::from);
        Some(Position {
            xyz: [x + 0.5, y, z + 0.5],
            ..lost.position
        })
    } else if place.dimension == Dimension::Overworld {
        world.bed_exit(place.position, rules).await?
    } else {
        world.anchor_exit(place.position, rules, spend).await?
    };
    Ok(match found {
        Some(position) => Respawn {
            dimension: place.dimension,
            position,
            lost: false,
        },
        None => lost,
    })
}

/// Puts the client into `dimension` at `position` after a death or a portal trip.
#[allow(clippy::too_many_arguments)]
async fn arrive(
    state: &State,
    writer: &mut Writer,
    inventory: &InventoryHandle,
    play: &mut PlayState,
    chunk_sender: &mpsc::Sender<StreamEvent>,
    dimension: Dimension,
    position: Position,
    travel_vitals: Option<(f32, i32, f32)>,
) -> Result<()> {
    let (health, food, saturation) = travel_vitals.unwrap_or((20.0, 20, 5.0));
    let data = state.data.as_ref().ok_or("game data unavailable")?;
    let overworld = state.world.as_ref().ok_or("world unavailable")?;
    let (mode, previous) = inventory.modes()?;
    writer
        .send(&crate::blast_packets::respawn(
            data.dimension_types[dimension.index()],
            dimension.key(),
            mode,
            previous,
            dimension == Dimension::Overworld
                && state.properties.level_type == crate::config::LevelType::Flat,
            travel_vitals.is_some(),
        ))
        .await?;
    writer
        .send(&crate::entity_packets::health(health, food, saturation))
        .await?;
    writer.send(&packets::abilities(mode, false)).await?;
    for packet in inventory.full_sync().await? {
        writer.send(&packet).await?;
    }
    play.stream.take();
    play.loaded.clear();
    play.position = (position.xyz[0], position.xyz[1], position.xyz[2]);
    play.rotation = (position.yaw, position.pitch);
    play.center = world_view::center(position.xyz[0], position.xyz[2]);
    play.desired = world_view::desired(play.center, play.radius);
    play.stream_epoch = play
        .stream_epoch
        .checked_add(1)
        .ok_or("chunk stream epoch exhausted")?;
    play.chunk_count = 0;
    play.streaming = true;
    play.flying = false;
    play.motion.reset();
    play.mining = None;
    play.boundary_notice = false;
    play.teleport_id = play
        .teleport_id
        .checked_add(1)
        .ok_or("teleport identifier exhausted")?;
    play.teleport_confirmed = false;
    let spawn = overworld.spawn();
    writer
        .send(&packets::world_spawn(
            &spawn.dimension,
            spawn.position,
            [spawn.yaw, spawn.pitch],
        ))
        .await?;
    writer
        .send(&packets::position_rotated(
            play.teleport_id,
            position.xyz,
            [position.yaw, position.pitch],
        ))
        .await?;
    writer.send(&packets::game_event(13, 0.0)).await?;
    if let Some(world) = state.world_in(dimension) {
        writer.send(&world.border_packet()).await?;
    }
    if dimension == Dimension::Overworld {
        writer
            .send(&overworld.time_packet_of(inventory.uuid())?)
            .await?;
        writer
            .send(&packets::change_difficulty(state.players.difficulty().id()))
            .await?;
        for packet in overworld.weather_packets()? {
            writer.send(&packet).await?;
        }
    }
    play.stream = Some(stream_chunks(
        chunk_sender.clone(),
        play.stream_epoch,
        play.center,
        &play.desired,
        &play.loaded,
    ));
    Ok(())
}

/// Passengers only turn their heads. The vehicle decides where they are.
fn ride_along(
    registration: &crate::players::PlayerHandle,
    play: &mut PlayState,
    next: Position,
) -> Result<bool> {
    let Some(seat) = registration.seat()? else {
        return Ok(false);
    };
    registration.move_to(Position {
        xyz: seat.xyz,
        on_ground: false,
        ..next
    })?;
    play.position = (seat.xyz[0], seat.xyz[1], seat.xyz[2]);
    play.rotation = (next.yaw, next.pitch);
    play.motion.reset();
    Ok(true)
}

async fn verify_motion(
    state: &State,
    world: &Arc<World>,
    play: &mut PlayState,
    profile: &VerifiedProfile,
    inventory: &InventoryHandle,
    current: [f64; 3],
    next: Position,
) -> Result<bool> {
    use crate::movement::{Outcome, caught, support};
    let survival = inventory.modes()?.0.mortal();
    if survival && !next.on_ground && current != next.xyz && state.players.gliding(profile.uuid)? {
        play.motion.reset();
        return Ok(false);
    }
    let outcome = play.motion.observe(
        current,
        next.xyz,
        next.on_ground,
        survival,
        state.properties.allow_flight
            || !state
                .players
                .rules
                .enabled(crate::runtime::rules::Rule::MovementCheck),
    );
    let Some(blocks) = &state.blocks else {
        return Ok(false);
    };
    match outcome {
        Outcome::NeedsSupport => {
            // The top of a fence is a block and a half high.
            let ground = support(world, blocks, next.xyz, 0.6).await;
            if let Outcome::Landed { height } = play.motion.settle(ground)
                && let Some((at, block)) = ground.under
            {
                let who = (profile.uuid, profile.name.as_str());
                state.landed(world, who, at, block, height).await?;
            }
            Ok(false)
        }
        Outcome::Flying => {
            let around = support(world, blocks, next.xyz, 2.0).await;
            Ok(!around.ground && !around.fluid)
        }
        Outcome::Moved | Outcome::Landed { .. } => {
            if play.motion.fall_distance() > 0.0 && caught(world, blocks, next.xyz).await {
                play.motion.catch();
            }
            Ok(false)
        }
    }
}

fn block_response(
    state: &State,
    uuid: Uuid,
    id: i32,
    sequence: u32,
    result: Result<()>,
) -> Result<()> {
    if *state.shutdown.borrow() {
        return Err("server is stopping; block operation outcome is not being acknowledged".into());
    }
    if let Some(world) = &state.world {
        world.check_available()?;
    }
    if let Err(error) = result {
        tracing::debug!(%uuid, sequence, "Block interaction rejected: {error}");
    }
    // The correction and sequence acknowledgement reconcile client prediction.
    let mut acknowledgement = vec![4];
    put_varint(sequence as i32, &mut acknowledgement);
    state
        .players
        .dispatch_batches(vec![(uuid, id, vec![bytes::Bytes::from(acknowledgement)])])?;
    Ok(())
}

async fn item_response(
    result: Result<()>,
    state: &State,
    inventory: &InventoryHandle,
    writer: &mut Writer,
) -> Result<()> {
    if let Err(error) = result {
        if crate::managed_tasks::is_cleanup_failure(error.as_ref()) {
            return Err(error);
        }
        if let Some(world) = &state.world {
            world.check_available()?;
        }
        tracing::debug!(%error, "Inventory action rejected");
        for packet in inventory.full_sync().await? {
            writer.send(&packet).await?;
        }
    }
    Ok(())
}

fn tpsbar_metrics(state: &State) -> (String, f32) {
    state.stats.lock().map_or_else(
        |_| ("Tick metrics unavailable".into(), 0.0),
        |stats| stats.bar(),
    )
}

async fn inventory_response(
    result: std::result::Result<PacketBatch, crate::player_inventory::InventoryServiceError>,
    inventory: &InventoryHandle,
    writer: &mut Writer,
) -> Result<()> {
    match result {
        Ok(packets) => {
            for packet in packets {
                writer.send(&packet).await?;
            }
        }
        Err(error) => {
            if crate::managed_tasks::is_cleanup_failure(&error) {
                return Err(error.into());
            }
            tracing::debug!(%error,"Inventory action rejected");
            for packet in inventory.full_sync().await? {
                writer.send(&packet).await?;
            }
        }
    }
    Ok(())
}

enum ChunkEvent {
    Unload(i32, i32),
    Begin(i32, i32),
    Chunk { x: i32, z: i32 },
    Finished,
}

struct StreamEvent {
    epoch: u64,
    event: ChunkEvent,
}

async fn write_chunk_event(
    event: ChunkEvent,
    writer: &mut Writer,
    world: &Arc<World>,
    loaded: &mut HashSet<(i32, i32)>,
    count: &mut i32,
) -> Result<bool> {
    match event {
        ChunkEvent::Unload(x, z) => {
            let mut packet = vec![38];
            packet.extend_from_slice(&z.to_be_bytes());
            packet.extend_from_slice(&x.to_be_bytes());
            writer.send(&packet).await?;
            loaded.remove(&(x, z));
        }
        ChunkEvent::Begin(x, z) => {
            *count = 0;
            writer.send(&packets::chunk_center(x, z)).await?;
            writer.send(&packets::chunk_batch_start()).await?;
        }
        ChunkEvent::Chunk { x, z } => {
            let packet = match world.packet(x, z).await {
                Ok(packet) => packet,
                Err(error) if World::missing_imported_chunk(error.as_ref()) => return Ok(false),
                Err(error) => return Err(error),
            };
            writer.send(&packet).await?;
            loaded.insert((x, z));
            *count += 1;
        }
        ChunkEvent::Finished => {
            writer.send(&packets::chunk_batch_finished(*count)).await?;
            return Ok(true);
        }
    }
    Ok(false)
}

fn stream_chunks(
    sender: mpsc::Sender<StreamEvent>,
    epoch: u64,
    center: (i32, i32),
    desired: &HashSet<(i32, i32)>,
    loaded: &HashSet<(i32, i32)>,
) -> AbortTask<Result<()>> {
    let removed: Vec<_> = loaded.difference(desired).copied().collect();
    let mut added: Vec<_> = desired.difference(loaded).copied().collect();
    added.sort_by_key(|&(x, z)| (x - center.0).abs() + (z - center.1).abs());
    AbortTask(tokio::spawn(async move {
        for (x, z) in removed {
            sender
                .send(StreamEvent {
                    epoch,
                    event: ChunkEvent::Unload(x, z),
                })
                .await?;
        }
        sender
            .send(StreamEvent {
                epoch,
                event: ChunkEvent::Begin(center.0, center.1),
            })
            .await?;
        for (x, z) in added {
            sender
                .send(StreamEvent {
                    epoch,
                    event: ChunkEvent::Chunk { x, z },
                })
                .await?;
        }
        sender
            .send(StreamEvent {
                epoch,
                event: ChunkEvent::Finished,
            })
            .await?;
        Ok(())
    }))
}

#[cfg(test)]
mod inbound_budget_tests {
    use super::*;
    use zerqon_protocol::inbound::PacketBudget;

    #[tokio::test]
    async fn reader_keeps_packet_memory_until_the_handler_releases_it() {
        let global = PacketBudget::new(8).unwrap();
        let account = global.connection(4).unwrap();
        let (shutdown, _) = watch::channel(false);
        let mut reader = Reader {
            io: Box::new(&b"\x04abcd\x04efgh"[..]),
            budget: account.clone(),
            compression: None,
            limit: 1024,
            deadline: Duration::from_secs(1),
            shutdown: shutdown.subscribe(),
        };
        let packet = reader.packet().await.unwrap();
        assert_eq!(packet.as_slice(), b"abcd");
        assert_eq!(account.snapshot().used_bytes, 4);
        assert_eq!(global.snapshot().used_bytes, 4);
        assert!(reader.packet().await.is_err());
        drop(packet);
        assert_eq!(account.snapshot().used_bytes, 0);
        assert_eq!(global.snapshot().used_bytes, 0);
    }

    #[tokio::test]
    async fn shutdown_releases_an_incomplete_inbound_frame_reservation() {
        let global = PacketBudget::new(4096).unwrap();
        let account = global.connection(2048).unwrap();
        let (shutdown, _) = watch::channel(false);
        let (input, mut peer) = tokio::io::duplex(32);
        let mut reader = Reader {
            io: Box::new(input),
            budget: account.clone(),
            compression: None,
            limit: 1024,
            deadline: Duration::from_secs(30),
            shutdown: shutdown.subscribe(),
        };
        peer.write_all(&[0x80, 8, 1]).await.unwrap();
        let pending = tokio::spawn(async move { reader.packet().await });
        timeout(Duration::from_secs(2), async {
            while account.snapshot().used_bytes == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("reader never reserved its incomplete frame");
        shutdown.send_replace(true);
        assert!(
            timeout(Duration::from_secs(1), pending)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
        assert_eq!(account.snapshot().used_bytes, 0);
        assert_eq!(global.snapshot().used_bytes, 0);
    }
}

#[cfg(test)]
mod configuration_deadline_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn profile(timeout: Duration) -> crate::client_policy::Negotiation {
        crate::client_policy::Negotiation::new(true, true, std::time::Instant::now(), timeout)
            .unwrap()
    }

    #[tokio::test]
    async fn expired_configuration_deadline_rejects_buffered_finish() {
        let (shutdown, _) = watch::channel(false);
        let (input, mut peer) = tokio::io::duplex(1024);
        let mut reader = Reader {
            io: Box::new(input),
            compression: None,
            limit: 1024,
            budget: zerqon_protocol::inbound::PacketBudget::new(4096)
                .unwrap()
                .connection(4096)
                .unwrap(),
            deadline: Duration::from_secs(30),
            shutdown: shutdown.subscribe(),
        };
        let start = std::time::Instant::now() - Duration::from_secs(2);
        let mut profile =
            crate::client_policy::Negotiation::new(true, true, start, Duration::from_secs(1))
                .unwrap();
        profile.finish(start).unwrap();
        write_frame(&mut peer, &[3], None).await.unwrap();
        assert!(configuration_packet(&mut reader, &profile).await.is_err());
    }

    #[tokio::test]
    async fn expired_configuration_send_writes_no_frame_bytes() {
        let (shutdown, _) = watch::channel(false);
        let (output, mut peer) = tokio::io::duplex(1024);
        let mut writer = Writer {
            io: Box::new(output),
            compression: None,
            deadline: Duration::from_secs(30),
            shutdown: shutdown.subscribe(),
            _control_transport: None,
        };
        let start = std::time::Instant::now() - Duration::from_secs(2);
        let profile =
            crate::client_policy::Negotiation::new(true, true, start, Duration::from_secs(1))
                .unwrap();
        assert!(
            configuration_send(&mut writer, &[3], &profile)
                .await
                .is_err()
        );
        drop(writer);
        let mut received = Vec::new();
        peer.read_to_end(&mut received).await.unwrap();
        assert!(received.is_empty());
    }

    #[tokio::test]
    async fn interrupted_configuration_write_does_not_append_a_disconnect_frame() {
        let (shutdown, _) = watch::channel(false);
        let (output, mut peer) = tokio::io::duplex(1);
        let mut writer = Writer {
            io: Box::new(output),
            compression: None,
            deadline: Duration::from_secs(30),
            shutdown: shutdown.subscribe(),
            _control_transport: None,
        };
        let profile = profile(Duration::from_millis(50));
        let pending =
            tokio::spawn(
                async move { configuration_send(&mut writer, &[13; 1024], &profile).await },
            );
        let first = peer.read_u8().await.unwrap();
        assert_eq!(first, 0x80);
        let result = timeout(Duration::from_secs(2), pending)
            .await
            .unwrap()
            .unwrap();
        assert!(result.is_err());
        let mut tail = Vec::new();
        timeout(Duration::from_secs(1), peer.read_to_end(&mut tail))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            tail,
            [8],
            "only the unfinished original frame prefix may remain"
        );
    }

    #[tokio::test]
    async fn configuration_frames_share_one_outbound_deadline() {
        let (shutdown, _) = watch::channel(false);
        let (output, mut peer) = tokio::io::duplex(1);
        let mut writer = Writer {
            io: Box::new(output),
            compression: None,
            deadline: Duration::from_secs(30),
            shutdown: shutdown.subscribe(),
            _control_transport: None,
        };
        let profile = profile(Duration::from_millis(90));
        let pending = tokio::spawn(async move {
            let mut completed = 0;
            for packet in [&[13, 1][..], &[7, 0], &[3]] {
                if configuration_send(&mut writer, packet, &profile)
                    .await
                    .is_err()
                {
                    break;
                }
                completed += 1;
            }
            completed
        });
        let drain = tokio::spawn(async move {
            for _ in 0..3 {
                tokio::time::sleep(Duration::from_millis(40)).await;
                if read_frame(&mut peer, 1024, None).await.is_err() {
                    break;
                }
            }
        });
        assert!(
            timeout(Duration::from_secs(2), pending)
                .await
                .unwrap()
                .unwrap()
                < 3
        );
        timeout(Duration::from_secs(1), drain)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn configuration_cancellation_interrupts_a_partial_inbound_frame() {
        let (shutdown, _) = watch::channel(false);
        let (input, mut peer) = tokio::io::duplex(1024);
        let mut reader = Reader {
            io: Box::new(input),
            compression: None,
            limit: 1024,
            budget: zerqon_protocol::inbound::PacketBudget::new(4096)
                .unwrap()
                .connection(4096)
                .unwrap(),
            deadline: Duration::from_secs(30),
            shutdown: shutdown.subscribe(),
        };
        peer.write_all(&[128, 8, 2]).await.unwrap();
        let profile = profile(Duration::from_secs(30));
        let pending =
            tokio::spawn(async move { configuration_packet(&mut reader, &profile).await });
        tokio::task::yield_now().await;
        shutdown.send_replace(true);
        assert!(
            timeout(Duration::from_secs(1), pending)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
    }

    #[tokio::test]
    async fn configuration_rejects_a_ready_read_that_finishes_after_the_deadline() {
        struct SlowReady {
            delayed: bool,
            bytes: &'static [u8],
        }
        impl AsyncRead for SlowReady {
            fn poll_read(
                mut self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
                buffer: &mut tokio::io::ReadBuf<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                if !self.delayed {
                    self.delayed = true;
                    std::thread::sleep(Duration::from_millis(100));
                }
                let count = self.bytes.len().min(buffer.remaining());
                buffer.put_slice(&self.bytes[..count]);
                self.bytes = &self.bytes[count..];
                std::task::Poll::Ready(Ok(()))
            }
        }
        let (shutdown, _) = watch::channel(false);
        let mut reader = Reader {
            io: Box::new(SlowReady {
                delayed: false,
                bytes: &[1, 3],
            }),
            compression: None,
            limit: 1024,
            budget: zerqon_protocol::inbound::PacketBudget::new(4096)
                .unwrap()
                .connection(4096)
                .unwrap(),
            deadline: Duration::from_secs(30),
            shutdown: shutdown.subscribe(),
        };
        assert!(
            configuration_packet(&mut reader, &profile(Duration::from_millis(50)))
                .await
                .is_err()
        );
    }
}

#[cfg(test)]
mod shutdown_tests {
    use super::*;
    use crate::runtime::block_update;

    #[tokio::test]
    async fn reader_created_after_shutdown_does_not_wait_for_network_timeout() {
        let (shutdown, _) = watch::channel(false);
        shutdown.send_replace(true);
        let (stream, _peer) = tokio::io::duplex(1);
        let mut reader = Reader {
            io: Box::new(stream),
            compression: None,
            limit: 1024,
            budget: zerqon_protocol::inbound::PacketBudget::new(4096)
                .unwrap()
                .connection(4096)
                .unwrap(),
            deadline: Duration::from_secs(30),
            shutdown: shutdown.subscribe(),
        };
        let result = timeout(Duration::from_millis(100), reader.packet()).await;
        assert!(matches!(result, Ok(Err(_))));
    }

    #[tokio::test]
    async fn shutdown_interrupts_a_blocked_socket_write() {
        let (shutdown, receiver) = watch::channel(false);
        let (stream, _peer) = tokio::io::duplex(1);
        let mut writer = Writer {
            io: Box::new(stream),
            compression: None,
            deadline: Duration::from_secs(30),
            shutdown: receiver,
            _control_transport: None,
        };
        let task = tokio::spawn(async move { writer.send(&[1; 1024]).await });
        tokio::task::yield_now().await;
        shutdown.send_replace(true);
        let result = timeout(Duration::from_millis(100), task).await;
        assert!(matches!(result, Ok(Ok(Err(_)))));
    }

    #[tokio::test]
    #[ignore = "requires prepared official 26.3 game data"]
    async fn queued_chunk_snapshot_cannot_overwrite_a_newer_delivered_block_change() {
        let directory = tempfile::tempdir().unwrap();
        crate::config::initialize(directory.path()).unwrap();
        let (shutdown, _) = watch::channel(false);
        let settings = crate::config::Settings {
            data_directory: std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(".cache/vanilla/26.3")
                .to_string_lossy()
                .into_owned(),
            spawn_mobs: false,
            java_plugins: false,
            ..Default::default()
        };
        let state = State::new(
            directory.path(),
            crate::config::Properties::parse("online-mode=false").unwrap(),
            settings,
            false,
            shutdown.clone(),
            None,
        )
        .await
        .unwrap();
        let world = state.world.as_ref().unwrap();
        let (sender, mut events) = mpsc::channel(4);
        let desired = HashSet::from([(0, 0)]);
        let mut loaded = HashSet::new();
        let _stream = stream_chunks(sender, 1, (0, 0), &desired, &loaded);
        assert!(matches!(
            events.recv().await.unwrap(),
            StreamEvent {
                epoch: 1,
                event: ChunkEvent::Begin(0, 0)
            }
        ));
        let queued = events.recv().await.unwrap();
        assert!(matches!(
            &queued,
            StreamEvent {
                epoch: 1,
                event: ChunkEvent::Chunk { x: 0, z: 0 }
            }
        ));
        let old = world.packet(0, 0).await.unwrap();
        let block = state.data.as_ref().unwrap().flat.bedrock;
        world.set_block(0, 70, 0, block).await.unwrap();
        let current = world.packet(0, 0).await.unwrap();
        assert_ne!(old, current);
        let (output, mut client) = tokio::io::duplex(2_097_151);
        let mut writer = Writer {
            io: Box::new(output),
            compression: None,
            deadline: Duration::from_secs(5),
            shutdown: shutdown.subscribe(),
            _control_transport: None,
        };
        let update = block_update(0, 70, 0, block);
        writer.send(&update).await.unwrap();
        let mut count = 0;
        write_chunk_event(queued.event, &mut writer, world, &mut loaded, &mut count)
            .await
            .unwrap();
        assert_eq!(
            read_frame(&mut client, 2_097_151, None).await.unwrap(),
            update
        );
        let delivered = read_frame(&mut client, 2_097_151, None).await.unwrap();
        assert!(
            delivered == current,
            "queued snapshot overwrote a newer delivered block change"
        );
        assert_eq!(loaded, desired);
        assert_eq!(count, 1);
    }
}

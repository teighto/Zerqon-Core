//! HAProxy PROXY v1/v2 for TCP listeners. Only the transport peer is trusted
//! to state an address. This never changes Minecraft account authentication.
use crate::config::Settings;
use std::{
    io::{self, ErrorKind},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    time::Duration,
};
use tokio::{io::AsyncReadExt, net::TcpStream, sync::watch};

const SIGNATURE: &[u8; 12] = b"\r\n\r\n\0\r\nQUIT\n";
const MAX_LINE: usize = 107;
const MAX_PAYLOAD: usize = 4096;

fn invalid() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "invalid PROXY protocol header")
}

pub(super) async fn client_ip(
    socket: &mut TcpStream,
    settings: &Settings,
    mut shutdown: watch::Receiver<bool>,
) -> io::Result<IpAddr> {
    let peer = socket.peer_addr()?.ip().to_canonical();
    if !settings.proxy_protocol {
        return Ok(peer);
    }
    if !settings
        .trusted_proxies
        .iter()
        .any(|net| net.contains(peer))
    {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "untrusted PROXY protocol peer",
        ));
    }
    if *shutdown.borrow() {
        return Err(ErrorKind::Interrupted.into());
    }
    let limit = Duration::from_secs(settings.connection_timeout_seconds.min(5));
    tokio::select! {
        _ = shutdown.changed() => Err(ErrorKind::Interrupted.into()),
        result = tokio::time::timeout(limit, read_header(socket, peer)) => {
            result.map_err(|_| io::Error::new(ErrorKind::TimedOut, "PROXY protocol header timed out"))?
        }
    }
}

async fn read_header(stream: &mut TcpStream, peer: IpAddr) -> io::Result<IpAddr> {
    let mut buffer = [0; MAX_LINE];
    // Fail on the first byte of a plain Minecraft handshake when the
    // listener requires a proxy, even if the client waits for our answer.
    buffer[0] = stream.read_u8().await?;
    if !matches!(buffer[0], b'P' | b'\r') {
        return Err(invalid());
    }
    stream.read_exact(&mut buffer[1..12]).await?;
    if &buffer[..12] == SIGNATURE {
        stream.read_exact(&mut buffer[12..16]).await?;
        let length = usize::from(u16::from_be_bytes([buffer[14], buffer[15]]));
        if !matches!(buffer[12], 0x20 | 0x21) || length > MAX_PAYLOAD {
            return Err(invalid());
        }
        let mut payload = vec![0; length];
        stream.read_exact(&mut payload).await?;
        return parse_v2(buffer[12], buffer[13], &payload, peer);
    }
    if !buffer.starts_with(b"PROXY ") || buffer[..12].contains(&b'\n') {
        return Err(invalid());
    }
    let mut used = 12;
    // A single write can contain the header, handshake and first packet.
    // Peek only up to the line bound and consume exactly through the LF.
    while used < MAX_LINE {
        let n = stream.peek(&mut buffer[used..]).await?;
        if n == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        let count = buffer[used..used + n]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(n, |i| i + 1);
        stream.read_exact(&mut buffer[used..used + count]).await?;
        used += count;
        if buffer[used - 1] == b'\n' {
            return parse_v1(&buffer[..used], peer);
        }
    }
    Err(invalid())
}

fn valid_port(value: &str) -> bool {
    (value.len() == 1 || !value.starts_with('0'))
        && value.bytes().all(|c| c.is_ascii_digit())
        && value.parse::<u16>().is_ok()
}

fn parse_v1(line: &[u8], peer: IpAddr) -> io::Result<IpAddr> {
    let line = line.strip_suffix(b"\r\n").ok_or_else(invalid)?;
    if !line.iter().all(|b| (0x20..=0x7e).contains(b)) {
        return Err(invalid());
    }
    let mut fields = std::str::from_utf8(line).map_err(|_| invalid())?.split(' ');
    if fields.next() != Some("PROXY") {
        return Err(invalid());
    }
    let family = fields.next().ok_or_else(invalid)?;
    if family == "UNKNOWN" {
        return Ok(peer);
    }
    let mut address = || -> io::Result<IpAddr> {
        let ip: IpAddr = fields
            .next()
            .ok_or_else(invalid)?
            .parse()
            .map_err(|_| invalid())?;
        match (family, ip) {
            ("TCP4", IpAddr::V4(_)) | ("TCP6", IpAddr::V6(_)) => Ok(ip),
            _ => Err(invalid()),
        }
    };
    let source = address()?;
    address()?;
    if !fields.next().is_some_and(valid_port)
        || !fields.next().is_some_and(valid_port)
        || fields.next().is_some()
    {
        return Err(invalid());
    }
    Ok(source.to_canonical())
}

fn parse_v2(command: u8, family: u8, data: &[u8], peer: IpAddr) -> io::Result<IpAddr> {
    // LOCAL (health checks) and UNSPEC do not assert a client address.
    let (source, mut extra) = match (command, family) {
        (0x20, _) | (0x21, 0) => return Ok(peer),
        (0x21, 0x11) if data.len() >= 12 => (
            IpAddr::V4(Ipv4Addr::new(data[0], data[1], data[2], data[3])),
            &data[12..],
        ),
        (0x21, 0x21) if data.len() >= 36 => {
            let bytes: [u8; 16] = data[..16].try_into().map_err(|_| invalid())?;
            (IpAddr::V6(Ipv6Addr::from(bytes)), &data[36..])
        }
        _ => return Err(invalid()),
    };
    // TLVs are opaque. Do not use any of them to grant identity or permissions.
    while !extra.is_empty() {
        let [_, hi, lo, rest @ ..] = extra else {
            return Err(invalid());
        };
        let size = usize::from(u16::from_be_bytes([*hi, *lo]));
        extra = rest.get(size..).ok_or_else(invalid)?;
    }
    Ok(source.to_canonical())
}

#[cfg(test)]
mod tests;

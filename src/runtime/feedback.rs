//! Native translated chat components for command results and operator messages.
use super::{CommandSource, State};
use crate::{Result, packets};
use bytes::Bytes;

fn field(out: &mut Vec<u8>, name: &str, value: &str) {
    out.push(8);
    out.extend_from_slice(&(name.len() as u16).to_be_bytes());
    out.extend_from_slice(name.as_bytes());
    let offset = out.len();
    packets::text_component(value, out);
    out.remove(offset); // a named NBT string already has its tag above
}

fn args_header(out: &mut Vec<u8>, count: usize) {
    out.extend_from_slice(&[9, 0, 4, b'w', b'i', b't', b'h', 10]);
    out.extend_from_slice(&(count as i32).to_be_bytes());
}

fn translated(key: &str, names: &[&str], mode: Option<&str>, admin: Option<&str>) -> Bytes {
    let mut out = vec![124, 10];
    if let Some(sender) = admin {
        field(&mut out, "translate", "chat.type.admin");
        field(&mut out, "color", "gray");
        out.extend_from_slice(b"\x01\x00\x06italic\x01");
        args_header(&mut out, 2);
        field(&mut out, "text", sender);
        out.push(0);
    }
    field(&mut out, "translate", key);
    let count = names.len() + usize::from(mode.is_some());
    if count > 0 {
        args_header(&mut out, count);
        for name in names {
            field(&mut out, "text", name);
            out.push(0);
        }
        if let Some(mode) = mode {
            field(&mut out, "translate", mode);
            out.push(0);
        }
    }
    if admin.is_some() {
        out.push(0);
    }
    out.extend_from_slice(&[0, 0]); // end component, overlay=false
    out.into()
}

pub(super) fn mode_changed(mode: &str) -> Bytes {
    translated("gameMode.changed", &[], Some(mode), None)
}

impl State {
    pub(crate) fn tell_operators(&self, message: &str) -> Result<()> {
        let recipients: Vec<_> = self
            .operators
            .lock()
            .map_err(|_| "operator lock poisoned")?
            .entries()
            .filter(|op| op.level > 0)
            .map(|op| op.uuid)
            .collect();
        for uuid in recipients {
            self.players
                .send_to(uuid, crate::packets::system_chat(message).into())?;
        }
        Ok(())
    }

    pub(super) fn notify_operators(
        &self,
        source: CommandSource<'_>,
        key: &str,
        names: &[&str],
        mode: Option<&str>,
    ) -> Result<()> {
        let feedback = self.players.rules.enabled(super::rules::Rule::Feedback);
        let (sender, exclude) = match source {
            CommandSource::Console => ("Server", None),
            CommandSource::Player {
                uuid,
                session_id,
                name,
            } => {
                if feedback {
                    self.players.dispatch_batches(vec![(
                        uuid,
                        session_id,
                        vec![translated(key, names, mode, None)],
                    )])?;
                }
                if self.players.rules.enabled(super::rules::Rule::CommandLog) {
                    tracing::info!(player=%name,command_result=key, ?names, ?mode, "Operator command");
                }
                (name, Some(uuid))
            }
        };
        if !feedback {
            return Ok(());
        }
        let recipients: Vec<_> = self
            .operators
            .lock()
            .map_err(|_| "operator lock poisoned")?
            .entries()
            .filter(|op| op.level > 0 && Some(op.uuid) != exclude)
            .map(|op| op.uuid)
            .collect();
        if !recipients.is_empty() {
            let packet = translated(key, names, mode, Some(sender));
            for uuid in recipients {
                self.players.send_to(uuid, packet.clone())?;
            }
        }
        Ok(())
    }
}

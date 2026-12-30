//! /dialog and /fetchprofile.
use super::{execute::outcome, select::namespaced, *};
use crate::{
    nbt::{Fields, Nbt},
    snbt,
};
use uuid::Uuid;
use zerqon_protocol::codec::put_varint;

const CLEAR: i32 = 142;
const SHOW: i32 = 143;
const DEEPEST: usize = 8;

/// A client that cannot read a dialog leaves the server, so wrong ones stop here.
fn check(dialog: &Nbt, depth: usize) -> Result<()> {
    let wrong = |what: &str| format!("Failed to parse dialog: {what}");
    if depth > DEEPEST {
        return Err(wrong("too many dialogs inside each other").into());
    }
    let has = |name: &str| dialog.get(name).is_some();
    let kind = dialog.get("type").and_then(Nbt::text);
    let kind = namespaced(kind.ok_or_else(|| wrong("No key type"))?);
    if !has("title") {
        return Err(wrong("No key title").into());
    }
    let (needed, buttons): (&[&str], &[&str]) = match kind.trim_start_matches("minecraft:") {
        "notice" => (&[], &["action"]),
        "confirmation" => (&["yes", "no"], &["yes", "no"]),
        "multi_action" => (&["actions"], &["exit_action"]),
        "dialog_list" => (&["dialogs"], &["exit_action"]),
        "server_links" => (&[], &["exit_action"]),
        _ => return Err(wrong(&format!("Unknown dialog type {kind}")).into()),
    };
    if let Some(name) = needed.iter().find(|name| !has(name)) {
        return Err(wrong(&format!("No key {name}")).into());
    }
    let button = |button: &Nbt| {
        if button.get("label").is_none() {
            return Err(wrong("No key label"));
        }
        match button.get("width").and_then(Nbt::number) {
            Some(width) if !(1.0..=1024.0).contains(&width) => {
                Err(wrong("a width must be from 1 to 1024"))
            }
            _ => Ok(()),
        }
    };
    for name in buttons {
        dialog.get(name).map_or(Ok(()), button)?;
    }
    if let Some(actions) = dialog.get("actions") {
        if actions.items().is_empty() {
            return Err(wrong("List must have contents").into());
        }
        actions.items().iter().try_for_each(button)?;
    }
    for name in ["title", "external_title"] {
        if let Some(text) = dialog.get(name) {
            crate::rich_text::encode(&text.json(), &mut Vec::new())?;
        }
    }
    for inner in dialog.get("dialogs").map_or(&[][..], Nbt::items) {
        if inner.text().is_none() {
            check(inner, depth + 1)?;
        }
    }
    Ok(())
}

fn packet(id: i32) -> Vec<u8> {
    let mut packet = Vec::new();
    put_varint(id, &mut packet);
    packet
}

/// How profiles look in items and commands.
fn profile((uuid, name): &(Uuid, String), properties: &[(String, String, Option<String>)]) -> Nbt {
    let bits = uuid.as_u128();
    let id = [96, 64, 32, 0].map(|shift| (bits >> shift) as i32);
    let mut fields = Fields::new();
    fields.insert("id".into(), Nbt::ints(id));
    fields.insert("name".into(), name.as_str().into());
    if !properties.is_empty() {
        let list = properties.iter().map(|(name, value, signature)| {
            let mut property = Fields::new();
            property.insert("name".into(), name.as_str().into());
            property.insert("value".into(), value.as_str().into());
            if let Some(signature) = signature {
                property.insert("signature".into(), signature.as_str().into());
            }
            Nbt::Compound(property)
        });
        fields.insert("properties".into(), Nbt::list(list));
    }
    Nbt::Compound(fields)
}

impl State {
    pub(super) async fn dialog_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let (packet, targets, done) = match args {
            [action, targets] if action == "clear" => {
                (packet(CLEAR), targets, "Cleared dialog for")
            }
            [action, targets, dialog] if action == "show" => {
                let mut packet = packet(SHOW);
                if dialog.starts_with('{') {
                    let dialog = snbt::parse(dialog)?;
                    check(&dialog, 0)?;
                    packet.push(0);
                    dialog.encode(&mut packet)?;
                } else {
                    let name = namespaced(dialog);
                    let data = self.data.as_ref().ok_or("Dialogs are unavailable")?;
                    let id = data.dialog(&name).ok_or_else(|| {
                        format!("Can't find element '{name}' of type 'minecraft:dialog'")
                    })?;
                    put_varint(id + 1, &mut packet);
                }
                (packet, targets, "Displayed dialog to")
            }
            _ => return usage(command),
        };
        let players = self.select_players(source, targets).await?;
        let packet = Bytes::from(packet);
        for player in &players {
            self.players.send_to(player.uuid, packet.clone())?;
        }
        outcome(players.len() as i32);
        Ok(vec![match players.as_slice() {
            [player] => format!("{done} {}", player.name),
            many => format!("{done} {} players", many.len()),
        }])
    }

    pub(super) async fn profile_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let (kind, wanted) = match args {
            [kind, wanted] => (kind.as_str(), wanted.as_str()),
            _ => return usage(command),
        };
        let (label, online) = match kind {
            "entity" => {
                let entity = self.select_entity(source, wanted).await?;
                if !entity.is_player() {
                    return Err(format!("Entity {} has no profile", entity.name).into());
                }
                (entity.name, Some(entity.uuid))
            }
            "id" => {
                let uuid = Uuid::parse_str(wanted).map_err(|_| "Invalid UUID")?;
                (uuid.to_string(), Some(uuid))
            }
            "name" => {
                let known = self.players.snapshots()?;
                let known = known
                    .iter()
                    .find(|player| player.name.eq_ignore_ascii_case(wanted));
                (wanted.to_owned(), known.map(|player| player.uuid))
            }
            _ => return usage(command),
        };
        let failed = || format!("Failed to resolve profile for {} {label}", title(kind));
        let found = match online.map(|uuid| self.players.identity(uuid)) {
            Some(Ok(Some(identity))) => {
                profile(&(identity.uuid, identity.name), &identity.properties)
            }
            _ => {
                let auth = self.auth.as_ref().ok_or_else(failed)?;
                let uuid = match online {
                    Some(uuid) => uuid,
                    None => {
                        let found = auth.lookup(wanted).await.map_err(|_| failed())?;
                        found.ok_or_else(failed)?.0
                    }
                };
                let found = auth.profile(uuid).await.map_err(|_| failed())?;
                let found = found.ok_or_else(failed)?;
                let properties: Vec<_> = found
                    .properties
                    .into_iter()
                    .map(|property| (property.name, property.value, property.signature))
                    .collect();
                profile(&(found.uuid, found.name), &properties)
            }
        };
        Ok(vec![format!(
            "Resolved profile for {} {label}: {}",
            title(kind),
            snbt::show(&found)
        )])
    }
}

fn title(kind: &str) -> &str {
    if kind == "id" { "ID" } else { kind }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_dialogs_that_clients_can_read_pass() {
        let test = |text: &str| check(&snbt::parse(text).unwrap(), 0);
        test("{type:notice,title:\"Hi\"}").unwrap();
        test("{type:'minecraft:confirmation',title:{text:Sure},yes:{label:Yes},no:{label:No}}")
            .unwrap();
        for wrong in [
            "{title:Hi}",
            "{type:notice}",
            "{type:window,title:Hi}",
            "{type:confirmation,title:Hi,yes:{label:Yes}}",
            "{type:multi_action,title:Hi,actions:[]}",
            "{type:multi_action,title:Hi,actions:[{width:20}]}",
            "{type:notice,title:Hi,action:{label:Ok,width:5000}}",
        ] {
            assert!(test(wrong).is_err(), "{wrong}");
        }
    }
}

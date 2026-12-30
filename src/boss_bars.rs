//! The bars of `/bossbar`. Each is shown to the players it was given to.
use crate::{Result, rich_text};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use uuid::Uuid;

pub(crate) use crate::packets::commands::{BAR_COLORS as COLORS, BAR_STYLES as STYLES};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Bar {
    pub id: Uuid,
    pub title: Value,
    pub color: u8,
    pub style: u8,
    pub value: i32,
    pub max: i32,
    pub visible: bool,
    pub players: BTreeSet<Uuid>,
}

impl Bar {
    pub(crate) fn new(title: Value) -> Self {
        Self {
            id: Uuid::new_v4(),
            title,
            color: 6,
            style: 0,
            value: 0,
            max: 100,
            visible: true,
            players: BTreeSet::new(),
        }
    }

    /// Shows the bar. A client that has it already gets it anew.
    pub(crate) fn packet(&self) -> Result<Bytes> {
        let mut out = vec![9];
        out.extend_from_slice(self.id.as_bytes());
        out.push(0);
        rich_text::encode(&self.title, &mut out)?;
        let progress = self.value.clamp(0, self.max) as f32 / self.max.max(1) as f32;
        out.extend_from_slice(&progress.to_be_bytes());
        out.extend_from_slice(&[self.color, self.style, 0]);
        Ok(out.into())
    }

    pub(crate) fn gone(&self) -> Bytes {
        crate::packets::bossbar_remove(self.id).into()
    }
}

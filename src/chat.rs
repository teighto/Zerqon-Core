use std::time::{Duration, Instant};

const SPAM_STEP: u32 = 20;
const SPAM_LIMIT: u32 = 200;
const DECAY: Duration = Duration::from_millis(50);

pub fn allowed_character(character: char) -> bool {
    character != '§' && character >= ' ' && character != '\u{7f}'
}

pub fn validate(message: &str) -> Result<&str, &'static str> {
    if !message.chars().all(allowed_character) {
        return Err("Illegal characters in chat");
    }
    let trimmed = message.trim();
    if trimmed.is_empty() {
        return Err("Empty chat message");
    }
    Ok(trimmed)
}

/// Commands that send text to other players count toward the chat spam limit.
pub fn messaging_command(input: &str) -> bool {
    let name = input.split_whitespace().next().unwrap_or("");
    let name = name.rsplit(':').next().unwrap_or(name);
    matches!(
        name.to_ascii_lowercase().as_str(),
        "msg" | "tell" | "w" | "me" | "say" | "teammsg" | "tm"
    )
}

pub fn player_line(name: &str, message: &str) -> String {
    format!("<{name}> {message}")
}

pub fn joined(name: &str) -> String {
    format!("§e{name} joined the game")
}

pub fn left(name: &str) -> String {
    format!("§e{name} left the game")
}

pub struct SpamGuard {
    level: u32,
    updated: Instant,
}

impl SpamGuard {
    pub fn new(now: Instant) -> Self {
        Self {
            level: 0,
            updated: now,
        }
    }

    pub fn record(&mut self, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.updated);
        let decayed = (elapsed.as_millis() / DECAY.as_millis()).min(u128::from(u32::MAX)) as u32;
        self.level = self.level.saturating_sub(decayed).saturating_add(SPAM_STEP);
        if decayed > 0 {
            self.updated = now;
        }
        self.level > SPAM_LIMIT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_messaging_commands_count_as_chat() {
        for input in [
            "msg Bob hi",
            "minecraft:tell Bob hi",
            "ME waves",
            "say hello",
        ] {
            assert!(messaging_command(input), "{input}");
        }
        for input in ["tps", "give Bob stone", "", "message"] {
            assert!(!messaging_command(input), "{input}");
        }
    }

    #[test]
    fn rejects_formatting_and_control_characters() {
        assert_eq!(validate("  hi there ").unwrap(), "hi there");
        assert_eq!(validate("привет").unwrap(), "привет");
        assert!(validate("§cred").is_err());
        assert!(validate("bell\u{7}").is_err());
        assert!(validate("   ").is_err());
    }

    #[test]
    fn spam_guard_matches_vanilla_budget() {
        let start = Instant::now();
        let mut guard = SpamGuard::new(start);
        for _ in 0..10 {
            assert!(!guard.record(start));
        }
        assert!(guard.record(start));
        let mut guard = SpamGuard::new(start);
        for index in 0..100 {
            assert!(!guard.record(start + Duration::from_secs(index)));
        }
    }
}

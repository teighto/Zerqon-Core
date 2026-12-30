//! What one player has reached, kept like the original in a file of the world.
use crate::Result;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub(crate) const DATA_VERSION: i32 = 5023;

/// Every reached criterion with its time in milliseconds.
type Reached = BTreeMap<String, i64>;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Progress(BTreeMap<String, Reached>);

impl Progress {
    pub(crate) fn reached(&self, id: &str) -> Option<&Reached> {
        self.0.get(id)
    }

    pub(crate) fn has(&self, id: &str, criterion: &str) -> bool {
        self.reached(id)
            .is_some_and(|reached| reached.contains_key(criterion))
    }

    pub(crate) fn ids(&self) -> impl Iterator<Item = &String> {
        self.0.keys()
    }

    /// Whether the criterion was not reached before.
    pub(crate) fn reach(&mut self, id: &str, criterion: &str, time: i64) -> bool {
        if self.has(id, criterion) {
            return false;
        }
        let reached = self.0.entry(id.to_owned()).or_default();
        reached.insert(criterion.to_owned(), time);
        true
    }

    pub(crate) fn lose(&mut self, id: &str, criterion: &str) -> bool {
        let Some(reached) = self.0.get_mut(id) else {
            return false;
        };
        let lost = reached.remove(criterion).is_some();
        if reached.is_empty() {
            self.0.remove(id);
        }
        lost
    }

    pub(crate) fn read(bytes: &[u8]) -> Result<Self> {
        let file: Map<String, Value> = serde_json::from_slice(bytes)?;
        let mut progress = Self::default();
        for (id, value) in &file {
            let Some(criteria) = value["criteria"].as_object() else {
                continue;
            };
            for (name, time) in criteria {
                let time = time.as_str().and_then(parse_time).unwrap_or(0);
                progress.reach(id, name, time);
            }
        }
        Ok(progress)
    }

    pub(crate) fn write(&self, done: impl Fn(&str) -> bool) -> Result<Vec<u8>> {
        let mut file = Map::new();
        for (id, reached) in &self.0 {
            let criteria: Map<_, _> = reached
                .iter()
                .map(|(name, time)| (name.clone(), json!(show_time(*time))))
                .collect();
            file.insert(id.clone(), json!({"criteria": criteria, "done": done(id)}));
        }
        file.insert("DataVersion".to_owned(), json!(DATA_VERSION));
        Ok(serde_json::to_vec_pretty(&file)?)
    }
}

const DAY: i64 = 86_400;

/// `2026-12-30 08:15:00 +0000`, the form of the original.
pub(crate) fn show_time(milliseconds: i64) -> String {
    let seconds = milliseconds.div_euclid(1000);
    let (days, rest) = (seconds.div_euclid(DAY), seconds.rem_euclid(DAY));
    let (year, month, day) = date(days);
    let (hour, minute, second) = (rest / 3600, rest / 60 % 60, rest % 60);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} +0000")
}

fn parse_time(text: &str) -> Option<i64> {
    let mut parts = text.split(' ');
    let numbers = |part: &str, mark: char| -> Option<[i64; 3]> {
        let found: Option<Vec<i64>> = part.split(mark).map(|number| number.parse().ok()).collect();
        found?.try_into().ok()
    };
    let [year, month, day] = numbers(parts.next()?, '-')?;
    let [hour, minute, second] = numbers(parts.next()?, ':')?;
    let zone: i64 = parts.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || !(0..=9999).contains(&year) {
        return None;
    }
    let offset = (zone / 100 * 60 + zone % 100) * 60;
    let seconds = days(year, month, day) * DAY + hour * 3600 + minute * 60 + second;
    Some((seconds - offset) * 1000)
}

/// Days since 1970 in the calendar of today, by the method of Howard Hinnant.
fn days(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

fn date(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let (era, day) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    let of_era = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let of_year = day - (365 * of_era + of_era / 4 - of_era / 100);
    let month = (5 * of_year + 2) / 153;
    let day = of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_have_the_form_of_the_original() {
        assert_eq!(show_time(0), "1970-01-01 00:00:00 +0000");
        assert_eq!(show_time(1_798_618_500_999), "2026-12-30 08:15:00 +0000");
        assert_eq!(show_time(1_709_164_799_000), "2024-02-28 23:59:59 +0000");
        assert_eq!(show_time(1_709_164_800_000), "2024-02-29 00:00:00 +0000");
        for time in [0, 951_782_400_000, 1_798_618_500_000, 4_102_444_799_000] {
            assert_eq!(parse_time(&show_time(time)), Some(time));
        }
        assert_eq!(parse_time("1970-01-01 03:30:00 +0330"), Some(0));
        assert_eq!(parse_time("1969-12-31 19:00:00 -0500"), Some(0));
        assert_eq!(parse_time("yesterday"), None);
    }

    #[test]
    fn files_keep_what_was_reached() {
        let mut progress = Progress::default();
        assert!(progress.reach("minecraft:story/root", "crafting_table", 5000));
        assert!(!progress.reach("minecraft:story/root", "crafting_table", 6000));
        let bytes = progress.write(|_| true).unwrap();
        let file: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(file["DataVersion"], DATA_VERSION);
        assert_eq!(file["minecraft:story/root"]["done"], true);
        assert_eq!(Progress::read(&bytes).unwrap(), progress);
        assert!(progress.lose("minecraft:story/root", "crafting_table"));
        assert_eq!(progress, Progress::default());
    }
}

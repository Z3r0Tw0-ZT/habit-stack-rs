//! The journal: one entry per day, with a mood, an optional writing prompt and
//! free text.

use crate::storage::Storage;
use anyhow::{anyhow, Context};
use chrono::{Datelike, NaiveDate};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub const MOODS: [(&str, &str); 5] = [
    ("\u{1F61E}", "Awful"),
    ("\u{1F641}", "Low"),
    ("\u{1F610}", "Okay"),
    ("\u{1F642}", "Good"),
    ("\u{1F604}", "Great"),
];

/// Offered one per day to anyone unsure what to write about. Entries store the
/// text they were given, so this list can change freely.
const PROMPTS: [&str; 40] = [
    "What made you smile today?",
    "What is one thing you are grateful for right now?",
    "What took the most energy today?",
    "Who did you enjoy spending time with lately?",
    "What is something small that went well?",
    "What would you like to remember about today?",
    "What has been on your mind the most?",
    "What did you learn today?",
    "When did you feel most like yourself today?",
    "What is something you are looking forward to?",
    "What would make tomorrow a little easier?",
    "What did you do today just for yourself?",
    "What is a worry you could set down for the night?",
    "Describe today in three words. Why those?",
    "What is something you handled better than you expected?",
    "What gave you energy today?",
    "What would you tell a friend who had your day?",
    "What is a sound, smell or taste you noticed today?",
    "What is one thing you would do differently?",
    "What are you proud of this week?",
    "What is a habit that is starting to feel natural?",
    "What have you been putting off, and why?",
    "Who would you like to thank, and what for?",
    "What does a good evening look like for you?",
    "What surprised you today?",
    "Where did you feel calm today?",
    "What is a question you are living with at the moment?",
    "What did you say no to, or wish you had?",
    "What is something beautiful you saw recently?",
    "How did your body feel today?",
    "What is a memory that came back to you lately?",
    "What is one kind thing someone did for you?",
    "What is one kind thing you did for someone?",
    "What would you do with a completely free day?",
    "What is getting better, even if slowly?",
    "What song, book or film fits your mood today?",
    "What do you need more of this week?",
    "What do you need less of this week?",
    "What is a small goal for the next few days?",
    "If today had a title, what would it be?",
];

/// The prompt to offer on `date`, or the one after `current` when the user
/// asks for another.
fn prompt_for(date: NaiveDate, current: Option<&str>) -> &'static str {
    let index = match current.and_then(|text| PROMPTS.iter().position(|p| *p == text)) {
        Some(index) => index + 1,
        None => date.num_days_from_ce().unsigned_abs() as usize,
    };
    PROMPTS[index % PROMPTS.len()]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub date: NaiveDate,
    /// 1 to 5, matching `MOODS`.
    pub mood: Option<u8>,
    pub prompt: Option<String>,
    pub text: String,
}

impl Entry {
    fn new(date: NaiveDate) -> Self {
        Self {
            date,
            mood: None,
            prompt: None,
            text: String::new(),
        }
    }

    /// A prompt alone is not an entry: nothing of the user's would be lost.
    pub fn is_blank(&self) -> bool {
        self.mood.is_none() && self.text.trim().is_empty()
    }

    pub fn mood_emoji(&self) -> &'static str {
        self.mood
            .and_then(|mood| MOODS.get(usize::from(mood).wrapping_sub(1)))
            .map_or("", |(emoji, _)| emoji)
    }

    /// The fields other than the date, as stored and as written to a backup.
    pub fn to_json(&self) -> Value {
        json!({ "mood": self.mood, "prompt": self.prompt, "text": self.text })
    }

    pub fn from_json(date: NaiveDate, item: &Value) -> anyhow::Result<Self> {
        let mood = match &item["mood"] {
            Value::Null => None,
            mood => Some(
                mood.as_u64()
                    .filter(|m| (1..=MOODS.len() as u64).contains(m))
                    .ok_or_else(|| anyhow!("bad mood"))? as u8,
            ),
        };
        let prompt = match &item["prompt"] {
            Value::Null => None,
            prompt => Some(prompt.as_str().ok_or_else(|| anyhow!("bad prompt"))?.into()),
        };
        let text = item["text"].as_str().ok_or_else(|| anyhow!("bad text"))?;
        Ok(Self {
            date,
            mood,
            prompt,
            text: text.to_string(),
        })
    }

    pub fn from_payload(date: NaiveDate, payload: &[u8]) -> anyhow::Result<Self> {
        let item: Value = serde_json::from_slice(payload).context("bad journal entry")?;
        Self::from_json(date, &item)
    }

    pub fn to_payload(&self) -> Vec<u8> {
        self.to_json().to_string().into_bytes()
    }
}

/// One line of the entries list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit<'a> {
    pub entry: &'a Entry,
    /// The start of the text, or the part around what was searched for.
    pub snippet: String,
}

pub struct Journal {
    entries: BTreeMap<NaiveDate, Entry>,
    /// The day on the page. Edits land here first and reach storage in `save`.
    draft: Entry,
    unsaved: bool,
}

impl Journal {
    pub fn load(storage: &Storage, today: NaiveDate) -> anyhow::Result<Self> {
        let mut entries = BTreeMap::new();
        for (date, payload) in storage.journal_rows()? {
            // One unreadable day must not cost the user all the others.
            if let Ok(entry) = Entry::from_payload(date, &payload) {
                entries.insert(date, entry);
            }
        }
        let mut journal = Self {
            entries,
            draft: Entry::new(today),
            unsaved: false,
        };
        journal.show(today);
        Ok(journal)
    }

    /// The day on the page, including edits that are not saved yet.
    pub fn draft(&self) -> &Entry {
        &self.draft
    }

    pub fn is_unsaved(&self) -> bool {
        self.unsaved
    }

    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.values()
    }

    fn show(&mut self, date: NaiveDate) {
        self.draft = self
            .entries
            .get(&date)
            .cloned()
            .unwrap_or_else(|| Entry::new(date));
        self.unsaved = false;
    }

    /// Turns to another day, saving this one first. There is nothing to write
    /// about a day that has not happened, so later than `today` is ignored.
    pub fn open(
        &mut self,
        storage: &Storage,
        date: NaiveDate,
        today: NaiveDate,
    ) -> anyhow::Result<()> {
        if date > today {
            return Ok(());
        }
        self.save(storage)?;
        self.show(date);
        Ok(())
    }

    pub fn set_text(&mut self, text: &str) {
        if self.draft.text != text {
            self.draft.text = text.to_string();
            self.unsaved = true;
        }
    }

    /// Picking the same mood again clears it.
    pub fn toggle_mood(&mut self, mood: u8) {
        if (1..=MOODS.len() as u8).contains(&mood) {
            self.draft.mood = (self.draft.mood != Some(mood)).then_some(mood);
            self.unsaved = true;
        }
    }

    /// Adds the day's prompt, or swaps the current one for the next.
    pub fn next_prompt(&mut self) {
        let prompt = prompt_for(self.draft.date, self.draft.prompt.as_deref());
        self.draft.prompt = Some(prompt.to_string());
        self.unsaved = true;
    }

    pub fn clear_prompt(&mut self) {
        self.unsaved |= self.draft.prompt.take().is_some();
    }

    /// Writes the day on the page if it changed. An entry with nothing left in
    /// it is removed, so an emptied day does not linger in the list.
    pub fn save(&mut self, storage: &Storage) -> anyhow::Result<()> {
        if !self.unsaved {
            return Ok(());
        }
        let date = self.draft.date;
        if self.draft.is_blank() {
            storage.delete_journal_row(date)?;
            self.entries.remove(&date);
        } else {
            storage.put_journal_row(date, &self.draft.to_payload())?;
            self.entries.insert(date, self.draft.clone());
        }
        self.unsaved = false;
        Ok(())
    }

    /// Entries containing `query` in their text or prompt, newest first: at
    /// most `limit` of them, and how many there are in all. An empty query
    /// matches everything.
    pub fn search(&self, query: &str, limit: usize) -> (Vec<Hit<'_>>, usize) {
        let query = query.trim();
        let mut hits = Vec::new();
        let mut total = 0;
        for entry in self.entries.values().rev() {
            let snippet = if query.is_empty() {
                snippet(&entry.text, 0)
            } else if let Some(at) = find_ignoring_case(&entry.text, query) {
                snippet(&entry.text, at)
            } else if let Some(prompt) = entry
                .prompt
                .as_deref()
                .filter(|prompt| find_ignoring_case(prompt, query).is_some())
            {
                prompt.to_string()
            } else {
                continue;
            };
            total += 1;
            if hits.len() < limit {
                hits.push(Hit { entry, snippet });
            }
        }
        (hits, total)
    }
}

/// Where `query` first appears, counted in characters. Compared one character
/// at a time because lowercasing can change how many there are.
fn find_ignoring_case(text: &str, query: &str) -> Option<usize> {
    let query: Vec<char> = query.to_lowercase().chars().collect();
    let text: Vec<(usize, char)> = text
        .chars()
        .enumerate()
        .flat_map(|(at, c)| c.to_lowercase().map(move |c| (at, c)))
        .collect();
    text.windows(query.len().max(1))
        .find(|window| window.iter().map(|(_, c)| c).eq(query.iter()))
        .map(|window| window[0].0)
}

/// About two lines of `text` on one line, starting a little before `at`.
fn snippet(text: &str, at: usize) -> String {
    const LEAD: usize = 24;
    const LENGTH: usize = 120;

    let start = if at > LEAD { at - LEAD } else { 0 };
    let mut rest = text.chars().skip(start);
    let words: String = rest.by_ref().take(LENGTH).collect();
    let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
    format!(
        "{}{words}{}",
        if start > 0 { "…" } else { "" },
        if rest.next().is_some() { "…" } else { "" }
    )
}

#[cfg(test)]
mod tests {
    use super::{find_ignoring_case, prompt_for, snippet, PROMPTS};
    use chrono::NaiveDate;

    #[test]
    fn asking_for_another_prompt_goes_through_them_all() {
        let date = NaiveDate::from_ymd_opt(2027, 1, 1).unwrap();
        let first = prompt_for(date, None);
        assert_eq!(first, prompt_for(date, None), "the same one all day");
        assert_ne!(first, prompt_for(date.succ_opt().unwrap(), None));

        let mut seen = std::collections::HashSet::from([first]);
        let mut current = first;
        for _ in 1..PROMPTS.len() {
            current = prompt_for(date, Some(current));
            seen.insert(current);
        }
        assert_eq!(seen.len(), PROMPTS.len());
        assert_eq!(prompt_for(date, Some(current)), first);
    }

    #[test]
    fn search_positions_survive_odd_lowercasing() {
        assert_eq!(find_ignoring_case("A Walk outside", "walk"), Some(2));
        // "İ" lowercases to two characters, which must not shift the rest.
        assert_eq!(find_ignoring_case("İİ Park", "PARK"), Some(3));
        assert_eq!(find_ignoring_case("short", "longer than it"), None);
    }

    #[test]
    fn snippets_are_one_line_and_mark_what_they_leave_out() {
        assert_eq!(snippet("one\n\ntwo", 0), "one two");
        let long = format!("{} needle {}", "a ".repeat(50), "b ".repeat(100));
        let cut = snippet(&long, 101);
        assert!(cut.starts_with('…') && cut.ends_with('…'));
        assert!(cut.contains("needle"));
    }
}

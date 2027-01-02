//! The pet: it grows as habits get done, and goes on adventures.
//!
//! Nothing here ever takes anything away for a missed day or a deleted habit.
//! Only undoing today's check-in or entry undoes what it earned, so that
//! ticking a habit on and off gains nothing.

use crate::storage::Storage;
use anyhow::bail;
use chrono::{Duration, NaiveDate, NaiveDateTime};
use uuid::Uuid;

/// For each habit done today.
pub const HABIT_XP: u32 = 10;
/// For writing today's journal entry.
pub const JOURNAL_XP: u32 = 15;
/// For an adventure, once the pet is home again.
pub const TRIP_XP: u32 = 20;

/// The most energy a day asks for, however many habits there are.
const MOST_ENERGY: u32 = 30;

pub const TRIP_MINUTES: i64 = 60;

pub const MAX_NAME_CHARS: usize = 20;
const DEFAULT_NAME: &str = "Pip";

/// What the pet has to tell after an adventure. Trips are stored by position in
/// this list, so only ever add to its end.
pub const STORIES: [&str; 30] = [
    "Followed a stream to a pond where the frogs were having a loud disagreement.",
    "Found a flat stone that was warm from the sun and sat on it for most of the hour.",
    "Met a snail heading the same way. It was a long walk.",
    "Climbed a hill to see what was behind it. Another hill, slightly taller.",
    "Shared a picnic blanket with some ants, who had arrived first.",
    "Tried to count the clouds and lost track at eleven.",
    "Brought back a feather, striped brown and white. It is now the best thing in the house.",
    "Watched a spider repair a web from start to finish.",
    "Got caught in a short shower and waited it out under a very big leaf.",
    "Found a hollow log with an echo and said hello to it about forty times.",
    "Raced a paper boat down the creek. The boat won.",
    "Learned that a beetle can carry far more than it looks like it can.",
    "Took a wrong turn and found blackberries.",
    "Listened to two birds sing the same song, one of them slightly wrong.",
    "Rolled down the big meadow twice. Once by accident.",
    "Found a button in the grass and has been wondering whose coat it came from.",
    "Said hello to a cat on a wall. It blinked back.",
    "Built a small tower of pebbles by the path. Seven high before it fell.",
    "Discovered that puddles are deeper than they look.",
    "Sat by the train line and waved at every window.",
    "Walked towards a rainbow for half an hour. It kept its distance.",
    "Helped a worm across the pavement after the rain.",
    "Watched the baker put out the bread and stayed for the smell.",
    "Collected three acorns and forgot where two of them are buried.",
    "Found a tree with a door-shaped hole in it. Knocked, to be polite.",
    "Followed a butterfly through four gardens and came home covered in grass.",
    "Spent the hour on a swing and only left because it was time to go.",
    "Heard an owl, looked for the owl, was looked at by the owl.",
    "Swapped a shiny pebble with a magpie for a shinier one.",
    "Lay in the long grass and listened to the bees get on with it.",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    Egg,
    Hatchling,
    Young,
    Adult,
}

impl Stage {
    const ALL: [Self; 4] = [Self::Egg, Self::Hatchling, Self::Young, Self::Adult];

    fn from_xp(xp: u32) -> Self {
        Self::ALL
            .into_iter()
            .rfind(|stage| xp >= stage.starts_at())
            .unwrap_or(Self::Egg)
    }

    pub fn starts_at(self) -> u32 {
        match self {
            Self::Egg => 0,
            Self::Hatchling => 30,
            Self::Young => 400,
            Self::Adult => 1500,
        }
    }

    pub fn next(self) -> Option<Self> {
        Self::ALL.get(self as usize + 1).copied()
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Egg => "Egg",
            Self::Hatchling => "Hatchling",
            Self::Young => "Young",
            Self::Adult => "Adult",
        }
    }
}

/// The stored pet itself, without what it has done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub name: String,
    pub color_index: u8,
    pub adopted_on: NaiveDate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    /// Refers to the habit that was done.
    Habit,
    Journal,
    /// Refers to one of `STORIES` by its position.
    Trip,
}

impl EventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Habit => "habit",
            Self::Journal => "journal",
            Self::Trip => "trip",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        [Self::Habit, Self::Journal, Self::Trip]
            .into_iter()
            .find(|kind| kind.as_str() == raw)
    }
}

/// Something that gave the pet XP, as it is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub date: NaiveDate,
    pub kind: EventKind,
    pub reference: String,
    pub xp: u32,
    /// When a trip began. Nothing else has a time.
    pub started_at: Option<NaiveDateTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trip {
    pub date: NaiveDate,
    pub story: usize,
    pub xp: u32,
    pub started_at: NaiveDateTime,
}

impl Trip {
    /// How the trip reads back, or `None` if a newer version of the app knew a
    /// story that this one does not.
    pub fn from_event(event: &Event) -> Option<Self> {
        Some(Self {
            date: event.date,
            story: event.reference.parse().ok()?,
            xp: event.xp,
            started_at: event.started_at?,
        })
    }

    pub fn text(&self) -> &'static str {
        STORIES.get(self.story).copied().unwrap_or("Had a lovely time.")
    }

    pub fn ends_at(&self) -> NaiveDateTime {
        self.started_at + Duration::minutes(TRIP_MINUTES)
    }

    /// A clock that was set back must not keep the pet away for longer, so a
    /// trip that seems to start later than now counts as over.
    fn is_out(&self, now: NaiveDateTime) -> bool {
        (self.started_at..self.ends_at()).contains(&now)
    }
}

#[derive(Debug, Clone)]
pub struct Pet {
    identity: Identity,
    /// Everything earned by habits and the journal, today included.
    care_xp: u32,
    energy: u32,
    /// Oldest first.
    trips: Vec<Trip>,
}

impl Pet {
    /// Reads the pet, or puts a new egg in storage if there is none yet.
    pub fn load(storage: &Storage, today: NaiveDate) -> anyhow::Result<Self> {
        let identity = match storage.pet()? {
            Some(identity) => identity,
            None => {
                let identity = Identity {
                    name: DEFAULT_NAME.to_string(),
                    color_index: 0,
                    adopted_on: today,
                };
                storage.set_pet(&identity)?;
                identity
            }
        };
        let mut pet = Self {
            identity,
            care_xp: 0,
            energy: 0,
            trips: Vec::new(),
        };
        pet.read(storage, today)?;
        Ok(pet)
    }

    fn read(&mut self, storage: &Storage, today: NaiveDate) -> anyhow::Result<()> {
        self.care_xp = storage.pet_care_xp()?;
        self.energy = storage
            .pet_events_on(today)?
            .iter()
            .filter(|event| event.kind != EventKind::Trip)
            .map(|event| event.xp)
            .sum();
        self.trips = storage.pet_trips()?;
        Ok(())
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    pub fn trips(&self) -> &[Trip] {
        &self.trips
    }

    /// Earned today by habits and the journal.
    pub fn energy(&self) -> u32 {
        self.energy
    }

    /// The energy it takes to go on an adventure.
    pub fn goal(habits: usize) -> u32 {
        (habits as u32)
            .saturating_mul(HABIT_XP)
            .clamp(HABIT_XP, MOST_ENERGY)
    }

    /// Includes an adventure only once the pet is back from it.
    pub fn xp(&self, now: NaiveDateTime) -> u32 {
        let trips = self.trips.iter().filter(|trip| !trip.is_out(now));
        self.care_xp + trips.map(|trip| trip.xp).sum::<u32>()
    }

    pub fn stage(&self, now: NaiveDateTime) -> Stage {
        Stage::from_xp(self.xp(now))
    }

    /// The adventure the pet is on right now.
    pub fn trip_out(&self, now: NaiveDateTime) -> Option<&Trip> {
        self.trips.iter().rev().find(|trip| trip.is_out(now))
    }

    pub fn trip_on(&self, date: NaiveDate) -> Option<&Trip> {
        self.trips.iter().rev().find(|trip| trip.date == date)
    }

    /// Whether the pet came out of its egg today. It stays in until tomorrow.
    pub fn hatched_today(&self, now: NaiveDateTime) -> bool {
        self.stage(now) > Stage::Egg && self.was_egg_yesterday(now)
    }

    /// An egg never goes anywhere, so there are no trips to count.
    fn was_egg_yesterday(&self, now: NaiveDateTime) -> bool {
        Stage::from_xp(self.xp(now).saturating_sub(self.energy)) == Stage::Egg
    }

    /// Brings today's events in line with what was done today, and sends the
    /// pet off when it has the energy. `habits` are all current ones with
    /// whether they are done.
    pub fn sync(
        &mut self,
        storage: &Storage,
        now: NaiveDateTime,
        today: NaiveDate,
        habits: &[(Uuid, bool)],
        wrote: bool,
    ) -> anyhow::Result<()> {
        let events = storage.pet_events_on(today)?;
        let mut wanted: Vec<(EventKind, String, u32, bool)> = habits
            .iter()
            .map(|(id, done)| (EventKind::Habit, id.to_string(), HABIT_XP, *done))
            .collect();
        wanted.push((EventKind::Journal, String::new(), JOURNAL_XP, wrote));

        storage.in_transaction(|| {
            for (kind, reference, xp, earned) in wanted {
                let has = events
                    .iter()
                    .any(|event| event.kind == kind && event.reference == reference);
                if earned && !has {
                    storage.add_pet_event(&Event {
                        date: today,
                        kind,
                        reference,
                        xp,
                        started_at: None,
                    })?;
                } else if !earned && has {
                    storage.delete_pet_event(today, kind, &reference)?;
                }
            }
            Ok(())
        })?;
        self.read(storage, today)?;

        let ready = self.energy >= Self::goal(habits.len())
            && !self.was_egg_yesterday(now)
            && self.trip_on(today).is_none()
            && self.trip_out(now).is_none();
        if ready {
            storage.add_pet_event(&Event {
                date: today,
                kind: EventKind::Trip,
                reference: self.next_story().to_string(),
                xp: TRIP_XP,
                started_at: Some(now),
            })?;
            self.read(storage, today)?;
        }
        Ok(())
    }

    /// The first story told the fewest times, so none repeats before all have
    /// been told.
    fn next_story(&self) -> usize {
        let told = |story| self.trips.iter().filter(|trip| trip.story == story).count();
        (0..STORIES.len()).min_by_key(|story| told(*story)).unwrap_or(0)
    }

    pub fn rename(&mut self, storage: &Storage, name: &str) -> anyhow::Result<()> {
        let identity = Identity {
            name: checked_name(name)?,
            ..self.identity.clone()
        };
        storage.set_pet(&identity)?;
        self.identity = identity;
        Ok(())
    }

    pub fn recolor(&mut self, storage: &Storage, color_index: u8) -> anyhow::Result<()> {
        let identity = Identity {
            color_index,
            ..self.identity.clone()
        };
        storage.set_pet(&identity)?;
        self.identity = identity;
        Ok(())
    }
}

/// The name without spaces around it. The error is ready to show.
pub fn checked_name(name: &str) -> anyhow::Result<String> {
    let name = name.trim();
    if name.is_empty() {
        bail!("A pet needs a name.");
    }
    if name.chars().count() > MAX_NAME_CHARS {
        bail!("Use at most {MAX_NAME_CHARS} characters.");
    }
    Ok(name.to_string())
}

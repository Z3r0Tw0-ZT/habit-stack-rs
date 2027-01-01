## Habit Stack – Project Docs

### Overview

Habit Stack is a privacy-first habit tracker written in Rust, for desktop and Android. All data is stored locally on the device, and the main visualization is a GitHub-style calendar graph that shows your habit activity over time in a modern, minimal UI built with Slint.

| Tab | What it does |
|---|---|
| Graph | Calendar graph, streaks and completion rate per habit |
| Today | Check off today's habits, and look after your pet |
| Journal | One entry a day, searchable, with mood insights |
| Habits | Add, recolour and delete habits, and set reminders |
| Settings | Appearance, pet, journal passcode, backups |

### Architecture

- **Language**: Rust
- **UI framework**: Slint (`src/ui.slint`, `AppWindow`)
- **Core modules**:
  - `src/model.rs` – domain types: `Habit`, `HabitEntry`, `HabitStatus`, `Reminder`
  - `src/reminders.rs` – works out which reminders are due
  - `src/journal.rs`, `src/journal/lock.rs` – journal entries, search, and the passcode
  - `src/photos.rs` – prepares pictures for the journal
  - `src/crypto.rs` – the key that encrypts a journal with a passcode
  - `src/insights.rs` – mood averages
  - `src/pet.rs` – what the pet earns, how it grows, and its adventures
  - `src/storage.rs`, `src/storage/` – SQLite-backed persistence via `rusqlite`
  - `src/backup.rs` – writes all stored data to an encrypted file and reads it back
  - `src/view_model.rs` – `AppState` and Git-graph-style calendar view model
  - `src/app.rs`, `src/app/` – Slint wiring and callbacks
  - `src/android_jni.rs` – the bridge to the Java code in `android/`
  - `src/lib.rs`, `src/main.rs` – library and desktop entrypoints
- **UI files**: `src/ui.slint` is the window, and `src/ui/` holds its pages and components.
- **Build script**: `build.rs` compiles the Slint UI at build time.

### Data & Privacy

- All data is stored **locally only** in a SQLite database named `habits.db`.
- The DB path is resolved via the `directories` crate to a platform-appropriate app-data directory.
- No networking crates (HTTP, WebSockets, analytics, telemetry) are used.
- **Settings → Back up now** saves everything in the app to one file, encrypted with a password you choose. On desktop it goes to the Downloads folder; on Android you pick the location. **Restore** reads such a file and, after you confirm, replaces everything in the app with it. Unencrypted `.json` backups from older versions can still be restored.
- **A forgotten backup password or journal passcode cannot be recovered.**

A backup is a `tar` archive encrypted in the open [age](https://age-encryption.org) format, so you can also open it without this app:

```bash
age -d habit-stack-backup-<time>.tar.age | tar x
```

### Journal

- One entry per day: a mood, text, an optional writing prompt, and up to 4 photos. Photos are shrunk and stored without their location data.
- **Insights** shows your moods over the last 30 days, the average per weekday, and how days with and without a habit compare. These are averages only, and can't show that one causes the other.
- **Settings → Journal passcode** encrypts every entry and photo. The journal then locks itself after 5 minutes without use, or after 1 minute in the background.
  - The dates of entries, and how many photos each has, stay readable in `habits.db`. Moods, prompts, text and photos do not.
  - A backup keeps a locked journal locked. To open it after restoring, you need the passcode it had when the backup was made.
  - On Android 9 and newer you can also unlock with your fingerprint. The passcode keeps working, and is needed again after restoring a backup or adding a fingerprint to the phone.
  - While the passcode is on, Android blocks screenshots of the app and hides its contents in the recent apps list.

### Pet

An egg waits on the Today tab. Each habit you check off gives it 10 energy, and writing in today's journal gives 15. Energy also counts as XP, which hatches the egg at 30, and makes it Young at 400 and an Adult at 1500.

Once a day, with enough energy (10 per habit, at most 30), it goes exploring for an hour and comes back with a story and 20 XP. An egg doesn't travel, and a pet stays home on the day it hatches.

Missed days and deleted habits never take anything away. Stories are stored by their position in `STORIES`, so only add new ones at the end of that list.

### Git-Style Habit Graph

- The calendar visualization is inspired by the GitHub contribution graph:
  - **Columns** represent weeks.
  - **Rows** represent days of the week (Mon–Sun).
  - **Cells** represent a day’s completion status for the default habit (or, in future, aggregated habits).
- The view-model (`AppState` in `src/view_model.rs`) builds:
  - `DayCell` – a single day with `date`, `status`, and derived properties.
  - `WeekColumn` – a week containing 7 `DayCell` items.
- The Slint UI defines:
  - Structs `GraphDay` and `GraphWeek` mirroring the Rust view-model.
  - A scrollable row of week columns rendered as small rounded rectangles.

### Running the App

From the project root:

```bash
cargo run
```

This will:

- Build the Slint UI via `build.rs`.
- Create or open the local `habits.db` database.
- Create a default habit (`Daily Check-in`) on first launch.
- Show the Git-style graph for the last several weeks and allow tapping a day to toggle completion.

### Android

The Android app lives in `android/`. See [android/README.md](android/README.md)
for building APKs locally and for the CI pipeline that publishes signed
releases when a `vX.Y.Z` tag is pushed.

### Testing

Run tests with:

```bash
cargo test
```

There is one file per area in `tests/`: storage and upgrades, view model, reminders, backups, journal, photos, passcode, insights and pet. The Android-only code has no automated tests; try it on a device.

### Future Extensions

- Multi-habit selection and per-habit filtering in the graph.
- Habit management screens (create/edit/archive, color selection, frequency goals).
- Day detail bottom sheet with notes and bulk status updates.


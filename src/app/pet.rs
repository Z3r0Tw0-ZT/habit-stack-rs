//! The pet on the Today tab and its page.

use super::{model, plural, push_state, AppWindow, Ctx, PetStory, PetView};
use crate::pet::{Pet, Stage, HABIT_XP, JOURNAL_XP};
use crate::view_model::{AppState, HABIT_PALETTE};
use chrono::{Local, NaiveDateTime};

/// Stories listed before "Show more".
const PAGE: i32 = 20;

/// What the pet is up to, in a sentence or two.
fn status(pet: &Pet, goal: u32, now: NaiveDateTime) -> String {
    let name = &pet.identity().name;
    if let Some(trip) = pet.trip_out(now) {
        return format!("Out exploring. Back around {}.", trip.ends_at().format("%H:%M"));
    }
    if pet.stage(now) == Stage::Egg {
        let left = Stage::Hatchling.starts_at() - pet.xp(now);
        return format!("An egg, for now. {left} XP until it hatches.");
    }
    if pet.trip_on(now.date()).is_some() {
        return "Back home, with a story to tell.".to_string();
    }
    if pet.hatched_today(now) {
        return "Just hatched! Staying in today to look around.".to_string();
    }
    match goal.saturating_sub(pet.energy()) {
        left if pet.energy() == 0 => {
            format!("Having a nap. {left} energy and {name} goes exploring.")
        }
        left => format!("Up and about. {left} more energy and {name} goes exploring."),
    }
}

fn view(state: &AppState) -> PetView {
    let now = Local::now().naive_local();
    let pet = &state.pet;
    let identity = pet.identity();
    let color_index = usize::from(identity.color_index) % HABIT_PALETTE.len();
    let goal = Pet::goal(state.habits.len());

    let xp = pet.xp(now);
    let stage = pet.stage(now);
    let (growth, growth_label) = match stage.next() {
        Some(next) => (
            (xp - stage.starts_at()) as f32 / (next.starts_at() - stage.starts_at()) as f32,
            format!("{xp} of {} XP until {}", next.starts_at(), next.label()),
        ),
        None => (1.0, format!("{xp} XP, all grown up")),
    };

    PetView {
        shown: state.pet_shown,
        name: identity.name.as_str().into(),
        color_index: color_index as i32,
        stage: stage as i32,
        stage_label: stage.label().into(),
        away: pet.trip_out(now).is_some(),
        awake: pet.energy() > 0,
        status: status(pet, goal, now).into(),
        growth,
        growth_label: growth_label.into(),
        energy: (pet.energy() as f32 / goal as f32).min(1.0),
        energy_label: format!("{} of {goal}", pet.energy().min(goal)).into(),
        trips_label: plural(pet.trips().len() as u32, "adventure").into(),
        since_label: format!("With you since {}", identity.adopted_on.format("%-d %b %Y")).into(),
    }
}

/// Shows the pet as it is now.
pub(super) fn push(app: &AppWindow, state: &AppState) {
    let now = Local::now().naive_local();
    app.set_pet(view(state));

    // The story of a trip is only known once the pet is back to tell it.
    let told = || state.pet.trips().iter().rev().filter(|trip| now >= trip.ends_at());
    let limit = app.get_pet_story_limit().max(PAGE) as usize;
    app.set_pet_stories(model(
        told()
            .take(limit)
            .map(|trip| PetStory {
                date: trip.date.format("%a, %-d %b %Y").to_string().into(),
                text: trip.text().into(),
            })
            .collect(),
    ));
    app.set_pet_has_more_stories(told().count() > limit);
}

/// Credits the pet with what was just done, and shows it.
pub(super) fn sync(app: &AppWindow, state: &mut AppState) {
    // The pet is no reason to interrupt what the user was doing.
    let _ = state.sync_pet();
    push(app, state);
}

/// Called every so often, to bring the pet home from a trip.
pub(super) fn tick(app: &AppWindow, state: &mut AppState) {
    let _ = state.sync_pet();
    if view(state) != app.get_pet() {
        push(app, state);
    }
}

pub(super) fn wire(app: &AppWindow, ctx: &Ctx) {
    app.set_pet_story_limit(PAGE);
    app.set_pet_rules(
        format!(
            "Each habit you check off gives {HABIT_XP} energy, and writing in today's journal \
             gives {JOURNAL_XP}. With enough energy for the day your pet goes exploring for an \
             hour. Energy also counts as XP, which makes it grow. Nothing is ever lost on days \
             you miss."
        )
        .into(),
    );

    app.on_pet_renamed({
        let ctx = ctx.clone();
        move |name| {
            ctx.run(|app, state| {
                let problem = state.pet.rename(&state.storage, &name).err();
                app.set_pet_name_problem(problem.map(|e| e.to_string()).unwrap_or_default().into());
                push(app, state);
            });
        }
    });

    app.on_pet_recolored({
        let ctx = ctx.clone();
        move |index| {
            ctx.run(|app, state| {
                let _ = state.pet.recolor(&state.storage, index.clamp(0, 255) as u8);
                push(app, state);
            });
        }
    });

    app.on_pet_more_stories({
        let ctx = ctx.clone();
        move || {
            ctx.run(|app, state| {
                app.set_pet_story_limit(app.get_pet_story_limit() + PAGE);
                push(app, state);
            });
        }
    });

    app.on_pet_shown_toggled({
        let ctx = ctx.clone();
        move |shown| {
            ctx.run(|app, state| {
                let _ = state.set_pet_shown(shown);
                push_state(app, state);
            });
        }
    });
}

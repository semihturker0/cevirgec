//! The practice page (decisions.md, D19): exercises built in
//! `cevirgec_core::practice` from the cards of the open text's language
//! pair. The page checks the answers itself; only typed answers come back
//! here to be judged. Nothing is saved: practice never moves a card's
//! review date.

use std::rc::Rc;

use cevirgec_core::card::Card;
use cevirgec_core::practice::{Exercise, Kind, Rng, Verdict, build, check_typed, usable};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{App, AppWindow, Logic, PracticeItem};

/// Questions in one session.
const SESSION: usize = 10;

pub(crate) fn wire(ui: &AppWindow, app: &Rc<App>) {
    let logic = ui.global::<Logic>();

    logic.on_open_practice({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move || {
            if let Some(ui) = ui_handle.upgrade() {
                ui.set_practice_course(false);
                ui.set_course_stage("".into());
                ui.set_practice_state("".into());
                ui.set_practice_usable(usable(&pair_cards(&app)).len() as i32);
                ui.set_page(6);
            }
        }
    });

    logic.on_start_practice({
        let (app, ui_handle) = (app.clone(), ui.as_weak());
        move |kind| {
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            let kind = Kind::from_code(&kind).unwrap_or(Kind::Mixed);
            // CEVIRGEC_PRACTICE_SEED: the same questions every time (previews).
            let mut rng = std::env::var("CEVIRGEC_PRACTICE_SEED")
                .ok()
                .and_then(|s| s.parse().ok())
                .map_or_else(Rng::from_entropy, Rng::new);
            let exercises = build(&pair_cards(&app), kind, SESSION, &mut rng);
            if exercises.is_empty() {
                ui.set_practice_state("too_few".into());
                return;
            }
            let items: Vec<PracticeItem> = exercises.into_iter().map(item).collect();
            ui.set_practice_items(ModelRc::new(VecModel::from(items)));
            ui.set_practice_kind(kind.code().into());
            ui.set_practice_index(0);
            ui.set_practice_score(0);
            ui.invoke_practice_reset();
            ui.set_practice_state("running".into());
        }
    });

    logic.on_check_typed(|answer, typed, lang| {
        match check_typed(&answer, &typed, &lang) {
            Verdict::Correct => "correct",
            Verdict::Almost => "almost",
            Verdict::Wrong => "wrong",
        }
        .into()
    });
}

/// Live cards of the open text's language pair.
fn pair_cards(app: &App) -> Vec<Card> {
    let languages = app.languages.borrow();
    match app.store.borrow().list_cards() {
        Ok(cards) => cards
            .into_iter()
            .filter(|c| c.source_lang == languages.source && c.target_lang == languages.target)
            .collect(),
        Err(e) => {
            report!("could not list cards for practice: {e}");
            Vec::new()
        }
    }
}

pub(crate) fn strings(items: Vec<String>) -> ModelRc<SharedString> {
    let items: Vec<SharedString> = items.into_iter().map(Into::into).collect();
    ModelRc::new(VecModel::from(items))
}

fn ints(items: Vec<usize>) -> ModelRc<i32> {
    let items: Vec<i32> = items.into_iter().map(|i| i as i32).collect();
    ModelRc::new(VecModel::from(items))
}

/// An exercise as the page shows it (one struct for all kinds). Course
/// lessons use it too (see course_ui).
pub(crate) fn item(exercise: Exercise) -> PracticeItem {
    match exercise {
        Exercise::Choice {
            prompt,
            options,
            answer,
            reverse,
            ..
        } => PracticeItem {
            kind: if reverse { "choice_reverse" } else { "choice" }.into(),
            prompt: prompt.into(),
            options: strings(options),
            answer: answer as i32,
            ..Default::default()
        },
        Exercise::Cloze {
            before,
            after,
            meaning,
            options,
            answer,
            ..
        } => PracticeItem {
            kind: "cloze".into(),
            before: before.into(),
            after: after.into(),
            hint: meaning.into(),
            options: strings(options),
            answer: answer as i32,
            ..Default::default()
        },
        Exercise::Typing {
            prompt,
            answer,
            lang,
            ..
        } => PracticeItem {
            kind: "typing".into(),
            prompt: prompt.into(),
            solution: answer.into(),
            lang: lang.into(),
            ..Default::default()
        },
        Exercise::Matching {
            words,
            meanings,
            pairs,
            ..
        } => {
            // Which word each meaning belongs to, so the page can grey out
            // a meaning once its word is matched.
            let mut owners = vec![0; pairs.len()];
            for (word, &meaning) in pairs.iter().enumerate() {
                owners[meaning] = word;
            }
            PracticeItem {
                kind: "matching".into(),
                words: strings(words),
                options: strings(meanings),
                pairs: ints(pairs),
                owners: ints(owners),
                ..Default::default()
            }
        }
    }
}

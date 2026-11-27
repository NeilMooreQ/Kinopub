//! «Поиск»: titles by name as the viewer types — from the library at once
//! (every key), then from kino.pub 350 ms after the last key while the
//! library is still filling or found little; older answers dropped.
use crate::{App, Card, on_ui, with_app};
use kinopub_core::Error;
use slint::{ModelRc, VecModel};
use std::{cell::RefCell, rc::Rc, time::Duration};

#[derive(Default)]
pub struct State {
    generation: u64,
    results: Option<Rc<VecModel<Card>>>,
    wait: slint::Timer,
    /// The text the shown results are for.
    shown: RefCell<String>,
    /// The titles the library found for it (the network adds the rest).
    local: RefCell<Vec<i64>>,
}

/// The results' cards of search `generation`, if still shown.
pub fn cards(app: &Rc<App>, generation: u64) -> Option<Rc<VecModel<Card>>> {
    let s = app.search.borrow();
    (s.generation == generation).then(|| s.results.clone()).flatten()
}

pub fn edited(app: &Rc<App>, text: &str) {
    let text = text.trim().to_string();
    let weak_app = Rc::downgrade(app);
    let s = app.search.borrow();
    if text.chars().count() < 2 {
        s.wait.stop();
        drop(s);
        show(app, &text, vec![], "");
        return;
    }
    drop(s);
    let local = app.library.search(&text, 60);
    let enough = local.len() >= 12 && kinopub_core::library::KINDS.iter().all(|k| app.library.sync_state(k).done);
    {
        let mut s = app.search.borrow_mut();
        s.generation += 1;
        *s.local.borrow_mut() = local.iter().map(|i| i.id).collect();
    }
    let cards: Vec<_> = local.iter().map(|i| crate::home::card(i, false)).collect();
    let status = if cards.is_empty() { "Ищем…".to_string() } else { String::new() };
    show(app, &text, cards, &status);
    let s = app.search.borrow();
    if enough {
        s.wait.stop();
        return;
    }
    s.wait.start(slint::TimerMode::SingleShot, Duration::from_millis(350), move || {
        if let Some(app) = weak_app.upgrade() {
            run(&app, text.clone());
        }
    });
}

fn run(app: &Rc<App>, text: String) {
    // The same search as the library's results: their art keeps coming.
    let generation = app.search.borrow().generation;
    let (client, weak) = (app.client.clone(), app.ui.clone());
    std::thread::spawn(move || {
        let r = client.search(&text, None, 1);
        on_ui(&weak, move |ui| {
            with_app(|app| {
                if app.search.borrow().generation != generation {
                    return;
                }
                match r {
                    Ok(page) => {
                        // What the library did not have, after what it did.
                        let local = app.search.borrow().local.borrow().clone();
                        let more: Vec<_> = page.items.iter().filter(|i| !local.contains(&i.id)).map(|i| crate::home::card(i, false)).collect();
                        if local.is_empty() && more.is_empty() {
                            ui.set_search_status(format!("Ничего не нашлось по «{text}»").into());
                        } else if !more.is_empty() {
                            add(app, generation, more);
                        }
                    }
                    Err(Error::LoggedOut) => crate::login::start(app),
                    Err(e) => ui.set_search_status(format!("Поиск не удался: {e}").into()),
                }
            })
        });
    });
}

fn show(app: &Rc<App>, text: &str, cards: Vec<crate::home::CardData>, status: &str) {
    let Some(ui) = app.ui.upgrade() else { return };
    let model = Rc::new(VecModel::<Card>::default());
    let generation = {
        let mut s = app.search.borrow_mut();
        s.results = Some(model.clone());
        *s.shown.borrow_mut() = text.to_string();
        s.generation
    };
    crate::home::fill(app, &model, cards, false, crate::home::Target::Search { generation });
    ui.set_results(ModelRc::from(model));
    ui.set_search_status(status.into());
}

/// More cards after the shown ones (same search).
fn add(app: &Rc<App>, generation: u64, more: Vec<crate::home::CardData>) {
    let Some(model) = cards(app, generation) else { return };
    crate::home::fill(app, &model, more, false, crate::home::Target::Search { generation });
    if let Some(ui) = app.ui.upgrade() {
        ui.set_search_status("".into());
    }
}


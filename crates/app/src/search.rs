//! «Поиск»: titles by name as the viewer types — a request 350 ms after the
//! last key, older answers dropped.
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
    s.wait.start(slint::TimerMode::SingleShot, Duration::from_millis(350), move || {
        if let Some(app) = weak_app.upgrade() {
            run(&app, text.clone());
        }
    });
}

fn run(app: &Rc<App>, text: String) {
    if *app.search.borrow().shown.borrow() == text {
        return;
    }
    let generation = {
        let mut s = app.search.borrow_mut();
        s.generation += 1;
        s.generation
    };
    if let Some(ui) = app.ui.upgrade() {
        ui.set_search_status("Ищем…".into());
    }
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
                        let cards: Vec<_> = page.items.iter().map(|i| crate::home::card(i, false)).collect();
                        let status = if cards.is_empty() { format!("Ничего не нашлось по «{text}»") } else { String::new() };
                        show(app, &text, cards, &status);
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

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

/// The filters as chosen on the page.
fn filter(app: &Rc<App>) -> kinopub_core::library::Filter {
    use kinopub_core::library::{Filter, Sort};
    let Some(ui) = app.ui.upgrade() else { return Filter::default() };
    let kinds: &[&str] = match ui.get_search_kind() {
        1 => &["movie", "4k", "3d"],
        2 => &["serial"],
        3 => &["documovie", "docuserial"],
        4 => &["tvshow"],
        5 => &["concert"],
        _ => &[],
    };
    let pick = |list: ModelRc<slint::SharedString>, i: i32| {
        if i <= 0 { String::new() } else { slint::Model::row_data(&list, i as usize).map(|s| s.to_string()).unwrap_or_default() }
    };
    let (year_from, year_to) = match ui.get_search_years() {
        1 => (2020, 2029),
        2 => (2010, 2019),
        3 => (2000, 2009),
        4 => (1990, 1999),
        5 => (1, 1989),
        _ => (0, 0),
    };
    Filter {
        kinds: kinds.iter().map(|k| k.to_string()).collect(),
        genre: pick(ui.get_search_genres(), ui.get_search_genre()),
        country: pick(ui.get_search_countries(), ui.get_search_country()),
        year_from,
        year_to,
        min_rating: match ui.get_search_rating() {
            1 => 6.,
            2 => 7.,
            3 => 8.,
            _ => 0.,
        },
        sort: match ui.get_search_sort() {
            1 => Sort::Popular,
            2 => Sort::Rating,
            3 => Sort::Year,
            4 => Sort::Updated,
            _ => Sort::Relevance,
        },
    }
}

/// The last searches, the newest first (kept in the library's notes).
const RECENT: &str = "recent_searches";

fn recent(app: &Rc<App>) -> Vec<String> {
    app.library.meta(RECENT).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
}

fn show_recent(app: &Rc<App>, list: &[String]) {
    if let Some(ui) = app.ui.upgrade() {
        ui.set_search_recent(ModelRc::from(Rc::new(VecModel::from(list.iter().map(slint::SharedString::from).collect::<Vec<_>>()))));
    }
}

/// `text` first among `list`: once, whatever its letters' case; a search
/// typed further (or cut short) takes its earlier form's place; ten kept.
fn with_recent(mut list: Vec<String>, text: &str) -> Vec<String> {
    let low = text.to_lowercase();
    list.retain(|q| {
        let q = q.to_lowercase();
        !(q.starts_with(&low) || low.starts_with(&q))
    });
    list.insert(0, text.to_string());
    list.truncate(10);
    list
}

/// The words searched for are worth keeping: a title was opened from the
/// results, or Enter pressed in the field.
pub fn remember(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    let text = ui.get_query().trim().to_string();
    if ui.get_tab() != crate::home::SEARCH as i32 || text.chars().count() < 2 {
        return;
    }
    let list = with_recent(recent(app), &text);
    app.library.set_meta(RECENT, &serde_json::to_string(&list).unwrap_or_default());
    show_recent(app, &list);
}

/// The kept searches onto the page (at the start).
pub fn load_recent(app: &Rc<App>) {
    show_recent(app, &recent(app));
}

/// One of the kept searches again.
pub fn pick_recent(app: &Rc<App>, text: &str) {
    if let Some(ui) = app.ui.upgrade() {
        ui.set_query(text.into());
    }
    edited(app, text);
}

pub fn clear_recent(app: &Rc<App>) {
    app.library.set_meta(RECENT, "[]");
    show_recent(app, &[]);
}

/// A filter changed: the same text again.
pub fn filtered(app: &Rc<App>) {
    let text = app.ui.upgrade().map(|ui| ui.get_query().to_string()).unwrap_or_default();
    edited(app, &text);
}

/// The genres and the countries for the filters' lists (once, from the
/// library, in the background).
pub fn load_facets(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    if slint::Model::row_count(&ui.get_search_genres()) > 1 {
        return;
    }
    let (library, weak) = (app.library.clone(), app.ui.clone());
    crate::bg::run(move || {
        let (genres, countries) = library.facets();
        on_ui(&weak, move |ui| {
            let model = |first: &str, v: Vec<String>| {
                let mut all = vec![slint::SharedString::from(first)];
                all.extend(v.into_iter().map(slint::SharedString::from));
                ModelRc::from(Rc::new(VecModel::from(all)))
            };
            ui.set_search_genres(model("Любой жанр", genres));
            ui.set_search_countries(model("Любая страна", countries));
        });
    });
}

pub fn edited(app: &Rc<App>, text: &str) {
    let _t = kinopub_core::trace::span("search::edited");
    let text = text.trim().to_string();
    let weak_app = Rc::downgrade(app);
    let f = filter(app);
    let s = app.search.borrow();
    if text.chars().count() < 2 {
        s.wait.stop();
        drop(s);
        // No name: the library by the filters alone (if any).
        if f.is_open() && f.sort == kinopub_core::library::Sort::Relevance {
            show(app, &text, vec![], "");
        } else {
            app.search.borrow_mut().generation += 1;
            let found = app.library.find("", &f, 240);
            let cards: Vec<_> = found.iter().map(|i| crate::home::card(i, false)).collect();
            let status = if cards.is_empty() { "Ничего не нашлось с такими фильтрами".to_string() } else { String::new() };
            show(app, &text, cards, &status);
        }
        return;
    }
    drop(s);
    let local = app.library.find(&text, &f, 60);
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
    // kino.pub's answer goes through the same filters.
    let f = filter(app);
    let (client, weak) = (app.client.clone(), app.ui.clone());
    crate::bg::run(move || {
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
                        let more: Vec<_> =
                            page.items.iter().filter(|i| !local.contains(&i.id) && f.accepts(i)).map(|i| crate::home::card(i, false)).collect();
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


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_searches_keep_one_form_of_each() {
        let list = with_recent(vec!["матр".into(), "Дюна".into()], "Матрица");
        assert_eq!(list, ["Матрица", "Дюна"]);
        let list = with_recent(list, "дюна");
        assert_eq!(list, ["дюна", "Матрица"]);
        let many = (0..12).fold(vec![], |l, i| with_recent(l, &format!("фильм {i:02}")));
        assert_eq!(many.len(), 10);
        assert_eq!(many[0], "фильм 11");
    }
}

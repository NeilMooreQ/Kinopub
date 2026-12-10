//! For checks: what the app does by itself when told through the
//! environment (a tab, a search, a title, steps a few seconds apart).
use crate::{App, AppWindow, chrome, detail, home, pip, player, search, with_app};
use slint::{
    ComponentHandle,
    platform::{Key, PointerEventButton, WindowEvent},
};
use std::rc::Rc;

pub fn start(app: &Rc<App>, ui: &AppWindow) {
    // KINOPUB_TAB=<n>, KINOPUB_QUERY=<text>: a tab, a search (checks).
    if let Some(tab) = std::env::var("KINOPUB_TAB").ok().and_then(|s| s.parse::<usize>().ok()) {
        home::pick_tab(app, tab);
    }
    if let Ok(q) = std::env::var("KINOPUB_QUERY") {
        home::pick_tab(app, home::SEARCH);
        ui.set_query(q.as_str().into());
        search::edited(app, &q);
    }
    // KINOPUB_OPEN=<id>: straight to a title (for checks).
    if let Some(id) = std::env::var("KINOPUB_OPEN").ok().and_then(|s| s.parse().ok()) {
        detail::open(app, id);
    }
    // KINOPUB_OPEN_EACH=<step,step,…>, a step every 4 s (checks: what
    // stalls): a title's id, `tab:<n>`, `q:<text>` (a search), `keep` (it among the last searches), `scroll:<px>`, `back`;
    // `mine`; the own lists: `list:new`, `list:name:<text>`, `list:add:<id>`, `list:open`,
    // `list:rename` (then `list:name:`), `list:watched:<0|1>`, `list:delete`, `list:confirm`, `lists` (the title page's
    // «В список»), `menu:<id>` / `menu:pick:<i>` (a card's menu);
    // as the mouse and the keys: `click:<x>/<y>`, `rclick:<x>/<y>` (the window's
    // px), `key:esc`, `key:enter`, `key:<text>` (typed);
    // `play` (where the viewer goes on), `quality:<i>` / `voice:<i>` / `out:<i>`
    // (picked from the player's menu), `seek:<share>`, `hud` (the controls shown), `jump:<±n>` / `vol:<±n>` / `mute` / `toggle` (as the keys, with their marks; `<step>@<file.png>` shoots the window a moment after), `random` (an episode), `pause`, `fail:<why>` / `spin` (the player's error, its loading), `settings`, `pip`, `pipto:<x>/<y>` (dragged there and let go), `untuck`, `full`, `min` / `hide` / `show` (the window), `dl` (the season
    // shown, downloaded), `shot:<file.png>`, `cards:<file>` (the page's
    // titles, shelf by shelf); the window's rect goes to
    // the trace after each.
    if let Ok(list) = std::env::var("KINOPUB_OPEN_EACH") {
        let steps: Vec<String> = list.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        for (i, step) in steps.into_iter().enumerate() {
            slint::Timer::single_shot(std::time::Duration::from_secs(4 * (i as u64 + 1)), move || {
                kinopub_core::trace::note(&format!("-- {step}"), std::time::Duration::ZERO);
                with_app(|app| {
                    let Some(ui) = app.ui.upgrade() else { return };
                    // `<step>@<file.png>`: the step, then the window's picture a
                    // third of a second after (a mark at its fullest).
                    let (step, at) = match step.split_once('@') {
                        Some((s, f)) => (s.to_string(), Some(f.to_string())),
                        None => (step.clone(), None),
                    };
                    if let Some(path) = at {
                        let weak = ui.as_weak();
                        slint::Timer::single_shot(std::time::Duration::from_millis(330), move || {
                            if let Some(ui) = weak.upgrade() {
                                player::shot_window(&ui, std::ffi::OsStr::new(&path));
                            }
                        });
                    }
                    if let Some(d) = step.strip_prefix("jump:").and_then(|n| n.parse::<i32>().ok()) {
                        // As the arrow keys: the jump and its mark.
                        player::step(app, 5. * d as f32);
                        ui.set_player_flash(d.signum());
                        ui.set_player_flash_tick(ui.get_player_flash_tick() + 1);
                    } else if let Some(d) = step.strip_prefix("vol:").and_then(|n| n.parse::<i32>().ok()) {
                        player::volume(app, d);
                        ui.set_player_vol_tick(ui.get_player_vol_tick() + 1);
                    } else if step == "mute" {
                        player::toggle_mute(app);
                        ui.set_player_vol_tick(ui.get_player_vol_tick() + 1);
                    } else if step == "toggle" {
                        player::toggle_pause(app);
                    } else if let Some(n) = step.strip_prefix("tab:").and_then(|n| n.parse().ok()) {
                        home::pick_tab(app, n);
                    } else if let Some(q) = step.strip_prefix("q:") {
                        home::pick_tab(app, home::SEARCH);
                        ui.set_query(q.into());
                        search::edited(app, q);
                    } else if let Some(px) = step.strip_prefix("scroll:").and_then(|n| n.parse::<f32>().ok()) {
                        // `scroll:<px>`: the page shown, that far down.
                        // (The player is at the head of the title's page.)
                        if ui.get_screen() == 2 || ui.get_screen() == 3 {
                            ui.set_detail_scroll(-px);
                        } else {
                            ui.set_home_scroll(-px);
                        }
                    } else if step == "keep" {
                        search::remember(app);
                    } else if step == "back" {
                        detail::back(app);
                    } else if step == "play" {
                        detail::play(app, detail::Want::Next);
                    } else if let Some(list) = step.strip_prefix("quality:") {
                        // `quality:0+1+0`: picks in a row (a hasty viewer).
                        for i in list.split('+').filter_map(|n| n.parse().ok()) {
                            player::pick_quality(app, i);
                        }
                    } else if let Some(i) = step.strip_prefix("voice:").and_then(|n| n.parse().ok()) {
                        player::pick_audio(app, i);
                    } else if step == "out:again" {
                        player::reopen_output();
                    } else if let Some(i) = step.strip_prefix("out:").and_then(|n| n.parse().ok()) {
                        player::pick_output(app, i);
                        eprintln!("outputs: {:?}, picked {}", slint::Model::iter(&ui.get_player_outputs()).collect::<Vec<_>>(), ui.get_player_output());
                    } else if let Some(t) = step.strip_prefix("seek:").and_then(|n| n.parse().ok()) {
                        // (A share of the video: `seek:0.85`.)
                        let t: f32 = t;
                        player::seek(app, t * ui.get_player_duration());
                    } else if step == "hud" {
                        // (Kept shown for the next step's picture.)
                        for k in 0..6 {
                            let weak = ui.as_weak();
                            slint::Timer::single_shot(std::time::Duration::from_secs(k), move || {
                                if let Some(ui) = weak.upgrade() {
                                    ui.set_player_wake(ui.get_player_wake().wrapping_add(1));
                                }
                            });
                        }
                    } else if step == "random" {
                        detail::play(app, detail::Want::Random);
                    } else if step == "min" {
                        ui.window().set_minimized(true);
                    } else if step == "hide" {
                        crate::tray::hide(app);
                        let _ = ui.hide();
                    } else if step == "show" {
                        ui.window().set_minimized(false);
                        crate::tray::show(app);
                    } else if step == "close" {
                        player::close(app);
                    } else if let Some(why) = step.strip_prefix("fail:") {
                        // `fail:<why>`: the player's error card, as if.
                        ui.set_player_buffering(false);
                        ui.set_player_error(why.into());
                    } else if step == "settings" {
                        crate::settings::open(app);
                    } else if step == "spin" {
                        ui.set_player_buffering(true);
                    } else if step == "pause" {
                        player::pause(app);
                    } else if step == "pip" {
                        pip::toggle(app);
                    } else if let Some(r) = step.strip_prefix("stretch:") {
                        // `stretch:x/y/w/h`: as if the viewer resized the
                        // window to there by its edge.
                        let v: Vec<i32> = r.split('/').filter_map(|n| n.parse().ok()).collect();
                        if let [x, y, w, h] = v[..] {
                            chrome::resized_to(x, y, w, h);
                        }
                    } else if let Some(r) = step.strip_prefix("pipto:") {
                        // `pipto:x/y`: picture in picture dragged there
                        // (its left top) and let go.
                        let v: Vec<i32> = r.split('/').filter_map(|n| n.parse().ok()).collect();
                        #[cfg(windows)]
                        if let ([x, y], Some((_, _, w, h))) = (&v[..], chrome::pip_rect()) {
                            chrome::pip_place(*x, *y, w, h);
                            pip::dropped(app);
                        }
                    } else if step == "untuck" {
                        pip::untuck(app);
                    } else if step == "full" {
                        player::toggle_fullscreen(app);
                    } else if step == "dl" {
                        detail::download_shown_season(app);
                    } else if step == "mine" {
                        home::pick_tab(app, home::BOOKMARKS);
                    } else if step == "list:new" {
                        // The own lists: the name sheet, a name given.
                        crate::lists::new_list(app, None);
                    } else if let Some(name) = step.strip_prefix("list:name:") {
                        crate::lists::named(app, name);
                    } else if let Some(id) = step.strip_prefix("list:add:").and_then(|n| n.parse::<i64>().ok()) {
                        // A title into the first list; its page.
                        if let Some(l) = app.library.user_lists().first() {
                            crate::lists::put(app, l.id, id, true);
                        }
                    } else if step == "list:open" {
                        if let Some(l) = app.library.user_lists().first() {
                            crate::lists::open(app, l.id);
                        }
                    } else if step == "list:rename" {
                        // The open list's name sheet.
                        crate::lists::rename(app);
                    } else if let Some(on) = step.strip_prefix("list:watched:") {
                        ui.set_list_watched(on == "1");
                        crate::lists::toggle_watched(app, on == "1");
                    } else if step == "list:delete" {
                        crate::lists::ask_delete(app);
                    } else if step == "list:confirm" {
                        crate::lists::delete(app);
                    } else if step == "lists" {
                        // «В список» on the title's page.
                        crate::lists::picker(app);
                    } else if let Some(i) = step.strip_prefix("menu:pick:").and_then(|n| n.parse::<i32>().ok()) {
                        ui.set_card_menu_open(false);
                        crate::lists::picked(app, i);
                    } else if let Some(id) = step.strip_prefix("menu:").and_then(|n| n.parse::<i64>().ok()) {
                        // A card's menu a third into the window (on a list's
                        // page, as the list's card).
                        let size = ui.window().size().to_logical(ui.window().scale_factor());
                        let list = if ui.get_tab() == home::LIST as i32 { ui.get_list_id() } else { Default::default() };
                        crate::lists::menu(app, id, size.width / 3., size.height / 3., &list);
                    } else if let Some((x, y)) = step.strip_prefix("click:").and_then(point) {
                        press(&ui, x, y, PointerEventButton::Left);
                    } else if let Some((x, y)) = step.strip_prefix("rclick:").and_then(point) {
                        press(&ui, x, y, PointerEventButton::Right);
                    } else if let Some(what) = step.strip_prefix("key:") {
                        keys(&ui, what);
                    } else if let Some(path) = step.strip_prefix("shot:") {
                        player::shot_window(&ui, std::ffi::OsStr::new(path));
                    } else if let Some(path) = step.strip_prefix("cards:") {
                        write_cards(&ui, path);
                    } else if let Ok(id) = step.parse() {
                        detail::open(app, id);
                    }
                    // Where the window is now (and in which mode).
                    let weak = ui.as_weak();
                    slint::Timer::single_shot(std::time::Duration::from_millis(1500), move || {
                        if let Some(ui) = weak.upgrade() {
                            let (p, s) = (ui.window().position(), ui.window().size());
                            let what = format!(
                                "window {}x{} at {},{} pip {} full {} max {} min {} · os {:?} client {:?}{}",
                                s.width,
                                s.height,
                                p.x,
                                p.y,
                                crate::pip::active(),
                                ui.get_player_fullscreen(),
                                ui.window().is_maximized(),
                                ui.window().is_minimized(),
                                chrome::rect(),
                                chrome::client(),
                                pip_note()
                            );
                            kinopub_core::trace::note(&what, std::time::Duration::ZERO);
                        }
                    });
                });
            });
        }
    }
}

/// `cards:<file>`: the page shown, a line each for its banner and its
/// shelves: the name, a tab, its titles' ids.
fn write_cards(ui: &AppWindow, path: &str) {
    use slint::Model;
    let ids = |ids: Vec<i32>| ids.iter().map(i32::to_string).collect::<Vec<_>>().join(",");
    let mut out = format!("banner\t{}\n", ids(ui.get_heroes().iter().map(|h| h.id).collect()));
    for s in ui.get_shelves().iter() {
        out += &format!("{}\t{}\n", s.title, ids(s.cards.iter().map(|c| c.id).collect()));
    }
    if let Err(e) = std::fs::write(path, out) {
        eprintln!("cards: {path}: {e}");
    }
}

/// `x/y`: a point of the window (logical px).
fn point(s: &str) -> Option<(f32, f32)> {
    let (x, y) = s.split_once('/')?;
    Some((x.parse().ok()?, y.parse().ok()?))
}

/// A click there, as the mouse's: over it, pressed, let go.
fn press(ui: &AppWindow, x: f32, y: f32, button: PointerEventButton) {
    let position = slint::LogicalPosition::new(x, y);
    let w = ui.window();
    w.dispatch_event(WindowEvent::PointerMoved { position });
    w.dispatch_event(WindowEvent::PointerPressed { position, button });
    w.dispatch_event(WindowEvent::PointerReleased { position, button });
}

/// Keys as typed: `esc`, `enter`, or text a letter at a time.
fn keys(ui: &AppWindow, what: &str) {
    let texts: Vec<slint::SharedString> = match what {
        "esc" => vec![Key::Escape.into()],
        "enter" => vec![Key::Return.into()],
        t => t.chars().map(|c| c.to_string().into()).collect(),
    };
    for text in texts {
        ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window().dispatch_event(WindowEvent::KeyReleased { text });
    }
}

/// Picture in picture's own window, for the trace (Windows).
fn pip_note() -> String {
    #[cfg(windows)]
    {
        format!(" · pip window {:?}", chrome::pip_rect())
    }
    #[cfg(not(windows))]
    {
        String::new()
    }
}

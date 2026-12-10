//! Back and forward, as in a browser: the tabs and the title pages seen,
//! in order. The mouse's side buttons, Alt+← / Alt+→, the keyboard's
//! browser keys and the page's own back button go through here.
use crate::App;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Place {
    Tab(usize),
    Title(i64),
    /// An own list's page.
    List(i64),
}

#[derive(Default)]
pub struct State {
    list: RefCell<Vec<Place>>,
    at: Cell<usize>,
    /// Going back or forward: the pages opened are not new places.
    moving: Cell<bool>,
}

/// A place the viewer went to (forward history after it is dropped).
pub fn visit(app: &Rc<App>, p: Place) {
    if app.nav.moving.get() {
        return;
    }
    let mut l = app.nav.list.borrow_mut();
    let at = app.nav.at.get();
    if l.get(at) == Some(&p) {
        return;
    }
    if !l.is_empty() {
        l.truncate(at + 1);
    }
    l.push(p);
    // Long enough for any evening.
    if l.len() > 200 {
        l.remove(0);
    }
    app.nav.at.set(l.len() - 1);
}

pub fn back(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    // What is over the page goes first.
    // (Windows: picture in picture's own window.)
    if ui.get_pip() || (cfg!(windows) && crate::pip::active()) {
        crate::pip::leave(app);
        return;
    }
    if ui.get_screen() == 3 {
        crate::player::close(app);
        return;
    }
    if ui.get_settings_open() {
        crate::settings::close(app);
        return;
    }
    let at = app.nav.at.get();
    if at == 0 {
        if ui.get_screen() == 2 {
            crate::detail::back(app);
        }
        return;
    }
    app.nav.at.set(at - 1);
    let p = app.nav.list.borrow()[at - 1];
    go(app, p);
}

pub fn forward(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    if ui.get_screen() == 3 || ui.get_pip() {
        return;
    }
    let at = app.nav.at.get();
    let Some(p) = app.nav.list.borrow().get(at + 1).copied() else { return };
    app.nav.at.set(at + 1);
    go(app, p);
}

fn go(app: &Rc<App>, p: Place) {
    let Some(ui) = app.ui.upgrade() else { return };
    app.nav.moving.set(true);
    match p {
        Place::Title(id) => crate::detail::open(app, id),
        Place::Tab(t) => {
            if ui.get_screen() == 2 {
                crate::detail::back(app);
            }
            if ui.get_tab() as usize != t {
                crate::home::pick_tab(app, t);
            }
        }
        Place::List(id) => {
            if ui.get_screen() == 2 {
                crate::detail::back(app);
            }
            // Deleted meanwhile: «Моё», where it was.
            if !crate::lists::open(app, id) {
                crate::home::pick_tab(app, crate::home::BOOKMARKS);
            }
        }
    }
    app.nav.moving.set(false);
}

//! The viewer's own lists («Нолан», «С женой: мелодрамы»): what each title
//! of a list is to the viewer now, and the order they show in. The series
//! with new episodes first, then the begun, then the not yet begun (the last
//! put first); the watched at the end, dimmed, only when the list shows them.
//! Nothing leaves a list by itself: the watched are only hidden.
//!
//! Watched means watched since it was put in the list: a film seen before
//! (put there to see again) stays until it is seen again to the end.
//!
//! On the window: a row for each list on «Моё» (none yet: what they are
//! for), a list's own page (the tab after search), «В список» on a title's
//! page, a card's menu (its right click) and the sheets to name a list and
//! to delete one.
use crate::{
    App, Card, ListPick, MenuEntry,
    home::{self, CardData, POSTERS, Row, Target},
};
use kinopub_core::{
    Item,
    library::{Progress, UserList},
};
use slint::{ModelRc, VecModel};
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

/// A series' episodes against what was watched.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct News {
    /// Out after the last one watched (nothing watched yet: none).
    pub new: usize,
    /// The next to watch: (season, episode).
    pub next: Option<(i64, i64)>,
    /// Every episode out is watched.
    pub done: bool,
    /// When the next one comes out («С3 Э1 — 12 декабря»; TMDB, through the
    /// household server).
    pub air: Option<String>,
}

/// News from the episodes out and those watched: (season, episode).
pub fn news_of(episodes: &[(i64, i64)], watched: &HashSet<(i64, i64)>) -> News {
    let mut episodes = episodes.to_vec();
    episodes.sort();
    let last = episodes.iter().rposition(|e| watched.contains(e));
    let next = match last {
        Some(i) => episodes.get(i + 1).copied(),
        None => episodes.first().copied(),
    };
    News { new: last.map_or(0, |i| episodes.len() - i - 1), next, done: last.is_some_and(|i| i + 1 == episodes.len()), air: None }
}

/// What a title of a list is to the viewer now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    /// A series with episodes out after the last one watched.
    New(usize),
    /// Begun and not through: how far into the video begun (0..1).
    Started(f32),
    /// Not begun since it was put in the list; `again`: watched before.
    Fresh { again: bool },
    /// Through since it was put in the list.
    Watched,
}

/// A title of a list as it shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: i64,
    /// When it was put in the list (unix s).
    pub added: i64,
    pub state: Status,
    /// When it was last watched (unix s; 0: not since it was put there):
    /// the begun and the watched go by it.
    pub touched: i64,
    /// A begun title's video begun (its card says which and what is left).
    pub begun: Option<Progress>,
}

/// Seen to the end: at 90 % (the player's mark), or marked by hand (the
/// place set to the end). A watched film begun again is not, until its end.
fn finished(p: &Progress) -> bool {
    p.watched && (p.duration <= 0 || p.time * 10 >= p.duration * 9)
}

/// How far into a video, for the card's bar.
fn share(p: &Progress) -> f32 {
    if p.duration > 0 { (p.time as f32 / p.duration as f32).clamp(0.02, 1.) } else { 0.02 }
}

/// A video part-way: not watched yet, or watched before and begun again
/// since it was put in the list. The last of them.
fn begun(added: i64, rows: &[Progress]) -> Option<&Progress> {
    rows.iter().filter(|p| p.time > 0 && !finished(p) && (!p.watched || p.changed > added)).max_by_key(|p| p.changed)
}

/// A film put in the list at `added`, by its places (`rows`).
pub fn film(id: i64, added: i64, rows: &[Progress]) -> Entry {
    let entry = |state, touched, at: Option<&Progress>| Entry { id, added, state, touched, begun: at.cloned() };
    if let Some(t) = rows.iter().filter(|p| finished(p) && p.changed > added).map(|p| p.changed).max() {
        return entry(Status::Watched, t, None);
    }
    if let Some(p) = begun(added, rows) {
        return entry(Status::Started(share(p)), p.changed, Some(p));
    }
    entry(Status::Fresh { again: rows.iter().any(|p| p.watched) }, 0, None)
}

/// A series put in the list at `added`, by its places and its news (none:
/// its episodes not known here). Through when every episode out is watched,
/// the last of them since it was put here (all seen before: not begun, as
/// a film seen before); a new episode brings it back, first.
pub fn series(id: i64, added: i64, rows: &[Progress], news: Option<&News>) -> Entry {
    let entry = |state, touched, at: Option<&Progress>| Entry { id, added, state, touched, begun: at.cloned() };
    let last_watched = rows.iter().filter(|p| p.changed > added).map(|p| p.changed).max().unwrap_or(0);
    if let Some(n) = news.filter(|n| n.new > 0) {
        return entry(Status::New(n.new), last_watched, None);
    }
    if news.is_some_and(|n| n.done) {
        let last = rows.iter().filter(|p| p.watched).max_by_key(|p| (p.season, p.video));
        if let Some(p) = last.filter(|p| finished(p) && p.changed > added) {
            return entry(Status::Watched, p.changed, None);
        }
    }
    if let Some(p) = begun(added, rows) {
        return entry(Status::Started(share(p)), p.changed, Some(p));
    }
    // Episodes not known: what was watched since it was put here is a
    // beginning (how far, not known).
    if news.is_none() && rows.iter().any(|p| p.watched && p.changed > added) {
        return entry(Status::Started(0.), last_watched, None);
    }
    entry(Status::Fresh { again: rows.iter().any(|p| p.watched) }, 0, None)
}

/// The order a list shows: new episodes (the most first), the begun (the
/// last watched first), the not begun (the last put first); the watched
/// last (the last watched first), only when the list shows them. Ties keep
/// the order given.
pub fn order(mut entries: Vec<Entry>, show_watched: bool) -> Vec<Entry> {
    use std::cmp::Reverse;
    if !show_watched {
        entries.retain(|e| e.state != Status::Watched);
    }
    entries.sort_by_key(|e| match e.state {
        Status::New(n) => (0, Reverse(n as i64), Reverse(e.added)),
        Status::Started(_) => (1, Reverse(e.touched), Reverse(e.added)),
        Status::Fresh { .. } => (2, Reverse(e.added), Reverse(0)),
        Status::Watched => (3, Reverse(e.touched), Reverse(e.added)),
    });
    entries
}

// ---- On the window ----

/// The lists on the window: the list on its page, the title page's «В
/// список», a card's menu, the name sheet, the question before deleting.
#[derive(Default)]
pub struct State {
    /// The list on its page (0: none yet) and its cards; another list, the
    /// generation bumped (late art of the one before is dropped).
    open: i64,
    generation: u64,
    cards: Option<Rc<VecModel<Card>>>,
    /// Changed while its page did not show: drawn again when it shows.
    stale: bool,
    /// «В список»'s lines: the lists, in the order shown.
    picks: Vec<i64>,
    /// A card's menu: its title, and what each line does.
    menu_item: i64,
    menu: Vec<Pick>,
    /// The name sheet: what for.
    naming: Option<Naming>,
    /// The list asked about (deleting).
    asked: i64,
}

#[derive(Clone, Copy)]
enum Naming {
    /// A new list (and a title to put in it).
    New(Option<i64>),
    Rename(i64),
}

/// A line of a card's menu.
#[derive(Clone, Copy)]
enum Pick {
    /// «Хочу посмотреть» / «Отслеживать», on or off.
    Saved,
    /// In this list or out of it.
    List(i64),
    /// A new list, the title in it.
    NewList,
    /// The film marked watched (true) or not.
    Watched(bool),
    /// Out of the list it shows in.
    Remove(i64),
}

/// An empty list's word on its page; on «Моё», after «Пока пусто».
const HOW_TO_ADD: &str = "Добавляйте сюда фильмы и сериалы: кнопка «В список» на их странице или правый клик по карточке.";

/// A title as kept here: its page, the answer kept, or at least its card.
fn title(app: &Rc<App>, id: i64) -> Option<Item> {
    app.library.detail(id).or_else(|| app.client.item_cached(id)).or_else(|| app.library.item(id))
}

/// An own list with what is in it as known here (a title not known yet is
/// left out until it is).
pub struct Held {
    pub list: UserList,
    /// (title, when it was put in, the title).
    titles: Vec<(i64, i64, Item)>,
}

impl Held {
    /// The series in it.
    pub fn series(&self) -> impl Iterator<Item = i64> + '_ {
        self.titles.iter().filter(|t| t.2.is_series()).map(|t| t.0)
    }

    /// Its titles as they show, in their order (the watched too, last).
    fn entries(&self, app: &Rc<App>, news: &HashMap<i64, News>) -> Vec<(Entry, &Item)> {
        let entries = self
            .titles
            .iter()
            .map(|(id, added, item)| {
                let rows = app.library.progress(*id);
                if item.is_series() { series(*id, *added, &rows, news.get(id)) } else { film(*id, *added, &rows) }
            })
            .collect();
        let items: HashMap<i64, &Item> = self.titles.iter().map(|(id, _, item)| (*id, item)).collect();
        order(entries, true).into_iter().filter_map(|e| items.get(&e.id).map(|i| (e, *i))).collect()
    }
}

fn hold(app: &Rc<App>, list: UserList) -> Held {
    let titles = app.library.list_members(list.id).into_iter().filter_map(|(id, added)| Some((id, added, title(app, id)?))).collect();
    Held { list, titles }
}

/// The own lists, in their order, with what is in them.
pub fn held(app: &Rc<App>) -> Vec<Held> {
    app.library.user_lists().into_iter().map(|l| hold(app, l)).collect()
}

/// How many films, series, and the watched among them.
fn counts(entries: &[(Entry, &Item)]) -> (usize, usize, usize) {
    let series = entries.iter().filter(|(_, i)| i.is_series()).count();
    let watched = entries.iter().filter(|(e, _)| e.state == Status::Watched).count();
    (entries.len() - series, series, watched)
}

/// A title's card in a list: what is new, how far, seen before; the
/// watched dimmed, with when the next episode comes.
fn card(e: &Entry, item: &Item, news: Option<&News>) -> CardData {
    let mut c = home::card(item, false);
    c.badge.clear();
    let next = news.and_then(|n| n.next);
    match e.state {
        Status::New(n) => {
            c.badge = format!("+{n}");
            c.subtitle = match next {
                Some((s, ep)) => format!("Новых серий: {n} · дальше С{s} Э{ep}"),
                None => format!("Новых серий: {n}"),
            };
        }
        Status::Started(share) => {
            c.progress = share;
            // Where it stopped and what is left, as «Продолжить просмотр»
            // says it; that not known, the next episode.
            let left = e.begun.as_ref().filter(|p| p.duration > 0).map(|p| ((p.duration - p.time).max(0) + 59) / 60);
            match (&e.begun, left) {
                (Some(p), Some(m)) if item.is_series() => c.subtitle = format!("С{} Э{} · осталось {m} мин", p.season, p.video),
                (Some(p), None) if item.is_series() => c.subtitle = format!("С{} Э{} · начата", p.season, p.video),
                (Some(_), Some(m)) => c.subtitle = format!("Осталось {m} мин"),
                _ => {
                    if let Some((s, ep)) = next {
                        c.subtitle = format!("Дальше С{s} Э{ep}");
                    }
                }
            }
        }
        Status::Fresh { again: true } => c.subtitle = "Уже смотрели".into(),
        Status::Fresh { again: false } => {}
        Status::Watched => {
            c.dim = true;
            c.subtitle = if item.is_series() {
                news.and_then(|n| n.air.clone()).unwrap_or_else(|| "Ждём новые серии".into())
            } else {
                "Просмотрено".into()
            };
        }
    }
    c
}

/// The cards a list shows: the watched only when it shows them.
fn cards_of(h: &Held, entries: &[(Entry, &Item)], news: &HashMap<i64, News>) -> Vec<CardData> {
    entries.iter().filter(|(e, _)| h.list.show_watched || e.state != Status::Watched).map(|(e, i)| card(e, i, news.get(&e.id))).collect()
}

/// An own list's row on «Моё»: what is left to watch (the watched too,
/// dimmed, when the list shows them), a word in place of no cards; `first`:
/// the lists' heading over it.
pub(crate) fn row(app: &Rc<App>, h: &Held, news: &HashMap<i64, News>, first: bool) -> Row {
    let entries = h.entries(app, news);
    let (films, series, watched) = counts(&entries);
    let total = films + series;
    let cards = cards_of(h, &entries, news);
    let (note, action) = match (total, cards.is_empty()) {
        (0, _) => (format!("Пока пусто. {HOW_TO_ADD}"), ""),
        (_, true) if series > 0 => ("Всё просмотрено. Сериал с новой серией вернётся сюда сам.".into(), "Показать просмотренные"),
        (_, true) => ("Всё просмотрено.".into(), "Показать просмотренные"),
        _ => (String::new(), ""),
    };
    Row {
        title: h.list.title.clone(),
        style: POSTERS,
        cards,
        list: h.list.id.to_string(),
        // How many; part watched: how many left (all watched: the note says).
        info: match (total, watched) {
            (0, _) => String::new(),
            (t, w) if w == 0 || w == t => t.to_string(),
            (t, w) => format!("осталось {} из {t}", t - w),
        },
        head: first,
        note,
        action: action.into(),
    }
}

/// No lists yet: what they are for, in their place on «Моё».
pub(crate) fn invite() -> Row {
    Row {
        title: "Мои списки".into(),
        style: POSTERS,
        note: "Собирайте свои подборки — «С друзьями: документалки», «Нолан», «Мелодрамы с женой» — и смотрите понемногу: \
               досмотренное прячется, а сериал с новой серией встаёт первым."
            .into(),
        action: "＋ Новый список".into(),
        ..Default::default()
    }
}

/// «7 фильмов · 3 сериала · просмотрено 2».
fn info(films: usize, series: usize, watched: usize) -> String {
    use crate::library_sync::plural;
    let mut parts = vec![];
    if films > 0 {
        parts.push(format!("{films} {}", plural(films as i64, "фильм", "фильма", "фильмов")));
    }
    if series > 0 {
        parts.push(format!("{series} {}", plural(series as i64, "сериал", "сериала", "сериалов")));
    }
    if watched > 0 {
        parts.push(format!("просмотрено {watched}"));
    }
    if parts.is_empty() { "Пока пусто".into() } else { parts.join(" · ") }
}

/// In one of the own lists (the title page's «В список» lit).
pub fn listed(app: &Rc<App>, item: i64) -> bool {
    let lists = app.library.lists_of(item);
    !lists.is_empty() && app.library.user_lists().iter().any(|l| lists.contains(&l.id))
}

/// Something of the lists changed here: to the household server, and
/// «Моё» and the list's page again.
fn changed_here(app: &Rc<App>) {
    crate::library_sync::mine();
    home::bookmarks_changed(app);
}

fn page_shown(app: &Rc<App>) -> bool {
    app.ui.upgrade().is_some_and(|ui| ui.get_tab() == home::LIST as i32 && ui.get_screen() == 1)
}

/// What a list shows changed (a mark, a list, a film played, news): its
/// page again, at once if it shows, else when it shows again.
pub fn changed(app: &Rc<App>) {
    if page_shown(app) {
        show(app);
    } else {
        app.lists.borrow_mut().stale = true;
    }
    // «В список» open over a title's page: the lists as they are now (one
    // deleted, or come from another computer).
    if let Some(ui) = app.ui.upgrade()
        && ui.get_screen() == 2
        && ui.get_save_open()
    {
        fill_picks(app, crate::detail::open_id(app));
    }
}

/// Home shows again (a title's page closed over it): the list's page as it
/// is now.
pub fn shown_again(app: &Rc<App>) {
    if page_shown(app) && app.lists.borrow().stale {
        show(app);
    }
}

/// The list page's cards, if `generation` is still the list shown.
pub fn cards(app: &Rc<App>, generation: u64) -> Option<Rc<VecModel<Card>>> {
    let s = app.lists.borrow();
    (s.generation == generation).then(|| s.cards.clone()).flatten()
}

/// An own list's title on «Моё» (its id as text): its page.
pub fn open_text(app: &Rc<App>, id: &str) {
    if let Ok(id) = id.parse::<i64>() {
        open(app, id);
    }
}

/// An own list's page: false if there is no such list (deleted meanwhile).
pub fn open(app: &Rc<App>, id: i64) -> bool {
    let Some(ui) = app.ui.upgrade() else { return false };
    if app.library.user_list(id).is_none() {
        return false;
    }
    crate::nav::visit(app, crate::nav::Place::List(id));
    crate::player::stop_trailer(app);
    home::keep_mine_scroll(app);
    let model = {
        let mut s = app.lists.borrow_mut();
        if s.open != id || s.cards.is_none() {
            s.open = id;
            s.generation += 1;
            s.cards = Some(Rc::new(VecModel::default()));
        }
        s.cards.clone()
    };
    ui.set_list_cards(model.map(ModelRc::from).unwrap_or_default());
    ui.set_tab(home::LIST as i32);
    show(app);
    true
}

/// The list's page from the library: its name, how many, the cards (the
/// same as shown stay in place, their art too).
fn show(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    let (id, generation, model) = {
        let mut s = app.lists.borrow_mut();
        s.stale = false;
        (s.open, s.generation, s.cards.clone())
    };
    let Some(model) = model else { return };
    let Some(list) = app.library.user_list(id) else {
        // Gone (deleted, here or on another computer): «Моё».
        if ui.get_tab() == home::LIST as i32 {
            home::pick_tab(app, home::BOOKMARKS);
        }
        return;
    };
    let h = hold(app, list);
    let news = home::news(app, &h.series().collect::<Vec<_>>());
    let entries = h.entries(app, &news);
    let (films, series, watched) = counts(&entries);
    let cards = cards_of(&h, &entries, &news);
    let note = match (films + series, cards.is_empty()) {
        (0, _) => HOW_TO_ADD,
        (_, true) => "Всё просмотрено. Включите «Показывать просмотренные», чтобы увидеть их.",
        _ => "",
    };
    ui.set_list_id(id.to_string().into());
    ui.set_list_title(h.list.title.as_str().into());
    ui.set_list_info(info(films, series, watched).into());
    ui.set_list_watched(h.list.show_watched);
    ui.set_list_note(note.into());
    home::put_cards(app, &model, cards, false, Target::List { generation });
}

/// «Показывать просмотренные» on the list's page.
pub fn toggle_watched(app: &Rc<App>, on: bool) {
    let id = app.lists.borrow().open;
    app.library.set_show_watched(id, on);
    changed_here(app);
}

/// A note's button on «Моё»: no lists yet, a new one; all watched, the
/// watched shown.
pub fn note_action(app: &Rc<App>, list: &str) {
    match list.parse::<i64>() {
        Ok(id) if id > 0 => {
            app.library.set_show_watched(id, true);
            changed_here(app);
        }
        _ => new_list(app, None),
    }
}

/// «Случайный»: one of the list's not watched yet, its page.
pub fn random(app: &Rc<App>) {
    use std::hash::{BuildHasher, Hasher};
    let id = app.lists.borrow().open;
    let Some(list) = app.library.user_list(id) else { return };
    let h = hold(app, list);
    let news = home::news(app, &h.series().collect::<Vec<_>>());
    let left: Vec<i64> = h.entries(app, &news).into_iter().filter(|(e, _)| e.state != Status::Watched).map(|(e, _)| e.id).collect();
    if left.is_empty() {
        crate::toast(app, "Смотреть нечего: всё просмотрено");
        return;
    }
    // (The standard library's own randomness: a hasher's seed.)
    let any = std::collections::hash_map::RandomState::new().build_hasher().finish() as usize % left.len();
    crate::detail::open(app, left[any]);
}

/// «Новый список» (on «Моё»; a card's menu, with the title to put in it):
/// the name sheet.
pub fn new_list(app: &Rc<App>, with: Option<i64>) {
    ask_name(app, Naming::New(with), "Новый список", "Создать", "");
}

/// «Переименовать» on the list's page.
pub fn rename(app: &Rc<App>) {
    let id = app.lists.borrow().open;
    if let Some(l) = app.library.user_list(id) {
        ask_name(app, Naming::Rename(id), "Переименовать список", "Сохранить", &l.title);
    }
}

fn ask_name(app: &Rc<App>, naming: Naming, heading: &str, action: &str, text: &str) {
    let Some(ui) = app.ui.upgrade() else { return };
    app.lists.borrow_mut().naming = Some(naming);
    ui.set_name_heading(heading.into());
    ui.set_name_action(action.into());
    ui.set_name_text(text.into());
    ui.set_name_open(true);
}

/// A list's name as kept (as long as the household server keeps); none if
/// blank.
fn name_of(text: &str) -> Option<String> {
    let t: String = text.trim().chars().take(100).collect();
    let t = t.trim_end();
    (!t.is_empty()).then(|| t.to_string())
}

/// The name sheet's button (or Enter): the list made or renamed. A blank
/// name does nothing (the sheet stays).
pub fn named(app: &Rc<App>, text: &str) {
    let Some(title) = name_of(text) else { return };
    let Some(naming) = app.lists.borrow_mut().naming.take() else { return };
    if let Some(ui) = app.ui.upgrade() {
        ui.set_name_open(false);
    }
    match naming {
        Naming::New(with) => create(app, &title, with),
        Naming::Rename(id) => {
            app.library.rename_list(id, &title);
            crate::toast(app, &format!("Теперь список называется «{title}»"));
            changed_here(app);
        }
    }
}

/// The name sheet let be (Esc, «Отмена», a click beside it).
pub fn unnamed(app: &Rc<App>) {
    app.lists.borrow_mut().naming = None;
    if let Some(ui) = app.ui.upgrade() {
        ui.set_name_open(false);
    }
}

/// A new list, first among the lists (`with` in it).
fn create(app: &Rc<App>, title: &str, with: Option<i64>) {
    let id = app.library.create_list(title);
    match with {
        Some(item) => {
            app.library.set_listed(&UserList::key(id), item, true);
            crate::toast(app, &format!("Добавлено в новый список «{title}»"));
            title_marks(app, item);
        }
        None => crate::toast(app, &format!("Список «{title}» создан")),
    }
    changed_here(app);
}

/// «Удалить список» on its page: asked first.
pub fn ask_delete(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    let id = app.lists.borrow().open;
    let Some(l) = app.library.user_list(id) else { return };
    app.lists.borrow_mut().asked = id;
    ui.set_confirm_heading(format!("Удалить список «{}»?", l.title).into());
    ui.set_confirm_text(
        "Фильмы и сериалы из него останутся где были — в «Хочу посмотреть», «Отслеживаю», просмотренном; исчезнет только сам список. Вернуть его будет нельзя."
            .into(),
    );
    ui.set_confirm_action("Удалить".into());
    ui.set_confirm_open(true);
}

/// «Удалить» in the question: the list goes (its page with it: «Моё»).
pub fn delete(app: &Rc<App>) {
    let id = std::mem::take(&mut app.lists.borrow_mut().asked);
    if let Some(ui) = app.ui.upgrade() {
        ui.set_confirm_open(false);
    }
    let Some(l) = app.library.user_list(id) else { return };
    app.library.remove_list(id);
    crate::toast(app, &format!("Список «{}» удалён", l.title));
    changed_here(app);
}

/// The question let be.
pub fn keep(app: &Rc<App>) {
    app.lists.borrow_mut().asked = 0;
    if let Some(ui) = app.ui.upgrade() {
        ui.set_confirm_open(false);
    }
}

/// «В список» on a title's page: the own lists to tick (and a new one).
pub fn picker(app: &Rc<App>) {
    fill_picks(app, crate::detail::open_id(app));
    if let Some(ui) = app.ui.upgrade() {
        ui.set_save_open(true);
    }
}

fn fill_picks(app: &Rc<App>, item: i64) {
    let Some(ui) = app.ui.upgrade() else { return };
    let lists = app.library.user_lists();
    let inside: HashSet<i64> = app.library.lists_of(item).into_iter().collect();
    let rows: Vec<ListPick> = lists.iter().map(|l| ListPick { title: l.title.as_str().into(), on: inside.contains(&l.id) }).collect();
    app.lists.borrow_mut().picks = lists.iter().map(|l| l.id).collect();
    ui.set_save_folders(ModelRc::from(Rc::new(VecModel::from(rows))));
}

/// A list ticked (or not) in «В список».
pub fn pick(app: &Rc<App>, index: i32) {
    let list = app.lists.borrow().picks.get(index.max(0) as usize).copied();
    let Some(list) = list else { return };
    let item = crate::detail::open_id(app);
    put(app, list, item, !app.library.is_listed(&UserList::key(list), item));
    fill_picks(app, item);
}

/// «Новый список» in «В список», its name typed there: made, the title in it.
pub fn pick_new(app: &Rc<App>, text: &str) {
    let Some(title) = name_of(text) else { return };
    let item = crate::detail::open_id(app);
    create(app, &title, Some(item));
    fill_picks(app, item);
}

/// `item` in list `list` or out of it, said in a toast.
pub(crate) fn put(app: &Rc<App>, list: i64, item: i64, on: bool) {
    let Some(l) = app.library.user_list(list) else { return };
    app.library.set_listed(&UserList::key(list), item, on);
    crate::toast(app, &if on { format!("Добавлено в «{}»", l.title) } else { format!("Убрано из «{}»", l.title) });
    title_marks(app, item);
    changed_here(app);
}

/// «Хочу посмотреть» (a film) or «Отслеживать» (a series), on or off.
fn toggle_saved(app: &Rc<App>, item: &Item) {
    let list = if item.is_series() { "follows" } else { "saved" };
    let on = !app.library.is_listed(list, item.id);
    app.library.set_listed(list, item.id, on);
    crate::toast(
        app,
        match (item.is_series(), on) {
            (true, true) => "Отслеживаю: новые серии — в «Моё»",
            (true, false) => "Больше не отслеживаю",
            (false, true) => "Добавлено в «Хочу посмотреть»",
            (false, false) => "Убрано из «Хочу посмотреть»",
        },
    );
    title_marks(app, item.id);
    changed_here(app);
}

/// The title's page, if it shows `item`: its «+» and «В список» as now.
fn title_marks(app: &Rc<App>, item: i64) {
    let Some(ui) = app.ui.upgrade() else { return };
    let mut d = ui.get_detail();
    if i64::from(d.id) != item {
        return;
    }
    d.saved = app.library.is_listed(if d.series { "follows" } else { "saved" }, item);
    ui.set_detail(d);
    ui.set_detail_listed(listed(app, item));
}

/// A card's right click at (x, y) of the window: what can be done with its
/// title (`list`: the own list it shows in, its id as text, or empty).
/// macOS: the system's menu; elsewhere the page's.
pub fn menu(app: &Rc<App>, id: i64, x: f32, y: f32, list: &str) {
    let Some(item) = title(app, id) else { return };
    let lib = &app.library;
    let line = |label: &str, symbol: &str, checked: bool| MenuEntry { label: label.into(), symbol: symbol.into(), checked };
    let mut lines: Vec<(MenuEntry, Pick)> = vec![if item.is_series() {
        (line("Отслеживать", "bell", lib.is_listed("follows", id)), Pick::Saved)
    } else {
        (line("Хочу посмотреть", "bookmark", lib.is_listed("saved", id)), Pick::Saved)
    }];
    let inside = lib.lists_of(id);
    for l in lib.user_lists() {
        lines.push((line(&format!("Список «{}»", l.title), "list.bullet", inside.contains(&l.id)), Pick::List(l.id)));
    }
    lines.push((line("Новый список…", "plus", false), Pick::NewList));
    if !item.is_series() {
        lines.push(if crate::detail::film_watched(app, id) {
            (line("Снять отметку «Просмотрено»", "eye.slash", false), Pick::Watched(false))
        } else {
            (line("Отметить просмотренным", "eye", false), Pick::Watched(true))
        });
    }
    if let Some(l) = list.parse::<i64>().ok().and_then(|l| lib.user_list(l)) {
        lines.push((line(&format!("Убрать из «{}»", l.title), "minus.circle", false), Pick::Remove(l.id)));
    }
    let entries: Vec<MenuEntry> = lines.iter().map(|(e, _)| e.clone()).collect();
    {
        let mut s = app.lists.borrow_mut();
        s.menu_item = id;
        s.menu = lines.into_iter().map(|(_, p)| p).collect();
    }
    #[cfg(target_os = "macos")]
    {
        let i = crate::menu::pop(&entries, x, y, false);
        if i >= 0 {
            picked(app, i);
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        if let Some(ui) = app.ui.upgrade() {
            ui.set_card_menu_entries(ModelRc::from(Rc::new(VecModel::from(entries))));
            ui.set_card_menu_x(x);
            ui.set_card_menu_y(y);
            ui.set_card_menu_open(true);
        }
    }
}

/// A line of the card's menu picked.
pub fn picked(app: &Rc<App>, i: i32) {
    let (pick, id) = {
        let s = app.lists.borrow();
        (s.menu.get(i.max(0) as usize).copied(), s.menu_item)
    };
    let Some(pick) = pick else { return };
    match pick {
        Pick::Saved => {
            if let Some(item) = title(app, id) {
                toggle_saved(app, &item);
            }
        }
        Pick::List(l) => put(app, l, id, !app.library.is_listed(&UserList::key(l), id)),
        Pick::NewList => new_list(app, Some(id)),
        Pick::Watched(on) => {
            crate::detail::mark_film(app, id, on);
            crate::toast(app, if on { "Отмечено просмотренным" } else { "Отметка «Просмотрено» снята" });
        }
        Pick::Remove(l) => put(app, l, id, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(season: i32, video: i32, time: i64, duration: i64, watched: bool, changed: i64) -> Progress {
        Progress { item: 1, season, video, time, duration, watched, changed }
    }

    #[test]
    fn news_counts_what_came_after_the_last_watched() {
        let eps = [(1, 1), (1, 2), (2, 1), (1, 3)];
        let none = news_of(&eps, &HashSet::new());
        assert_eq!((none.new, none.next, none.done), (0, Some((1, 1)), false));
        let some = news_of(&eps, &[(1, 2)].into());
        assert_eq!((some.new, some.next, some.done), (2, Some((1, 3)), false));
        let all = news_of(&eps, &[(2, 1)].into());
        assert_eq!((all.new, all.next, all.done), (0, None, true));
        assert!(!news_of(&[], &HashSet::new()).done);
    }

    #[test]
    fn a_film_is_watched_once_seen_to_the_end_after_it_was_put_in() {
        let added = 1000;
        // Not begun.
        assert_eq!(film(1, added, &[]).state, Status::Fresh { again: false });
        // Part-way (even from before it was put in): begun, how far.
        assert_eq!(film(1, added, &[row(0, 1, 3600, 7200, false, 900)]).state, Status::Started(0.5));
        // At 90 % in the player, or marked by hand (the place at the end).
        assert_eq!(film(1, added, &[row(0, 1, 6500, 7200, true, 1100)]), Entry { id: 1, added, state: Status::Watched, touched: 1100, begun: None });
        // The begun keeps its place for the card («Осталось 60 мин»).
        assert_eq!(film(1, added, &[row(0, 1, 3600, 7200, false, 900)]).begun.map(|p| p.time), Some(3600));
        assert_eq!(film(1, added, &[row(0, 1, 7200, 7200, true, 1100)]).state, Status::Watched);
        // Duration not known: the mark is enough.
        assert_eq!(film(1, added, &[row(0, 1, 0, 0, true, 1100)]).state, Status::Watched);
    }

    #[test]
    fn a_film_seen_before_stays_until_seen_again() {
        let added = 1000;
        let before = row(0, 1, 7000, 7200, true, 500);
        assert_eq!(film(1, added, std::slice::from_ref(&before)).state, Status::Fresh { again: true });
        // kino.pub's own mark (changed 0): seen before too.
        assert_eq!(film(1, added, &[row(0, 1, 0, 7200, true, 0)]).state, Status::Fresh { again: true });
        // Begun again (the player keeps the mark while it plays): part-way.
        assert_eq!(film(1, added, &[row(0, 1, 1800, 7200, true, 1200)]).state, Status::Started(0.25));
        // Opened and closed at once: still not begun.
        assert_eq!(film(1, added, &[row(0, 1, 0, 7200, true, 1200)]).state, Status::Fresh { again: true });
        // To the end again: watched.
        assert_eq!(film(1, added, &[row(0, 1, 7100, 7200, true, 1300)]).state, Status::Watched);
    }

    #[test]
    fn a_series_comes_back_first_with_a_new_episode() {
        let added = 1000;
        let news = |new: usize, done: bool| News { new, next: None, done, air: None };
        let rows = [row(1, 1, 2500, 2600, true, 1100), row(1, 2, 2550, 2600, true, 1200)];
        // Every episode out seen since it was put here: through.
        assert_eq!(series(1, added, &rows, Some(&news(0, true))), Entry { id: 1, added, state: Status::Watched, touched: 1200, begun: None });
        // One more came out: new, first.
        assert_eq!(series(1, added, &rows, Some(&news(1, false))).state, Status::New(1));
        // All seen before it was put here: not begun (seen before).
        let before = [row(1, 1, 2500, 2600, true, 100), row(1, 2, 2550, 2600, true, 200)];
        assert_eq!(series(1, added, &before, Some(&news(0, true))).state, Status::Fresh { again: true });
        // An episode part-way: begun.
        let part = [row(1, 1, 1300, 2600, false, 1100)];
        assert_eq!(series(1, added, &part, Some(&news(0, false))).state, Status::Started(0.5));
        // Episodes not known: watched since, a beginning.
        assert_eq!(series(1, added, &rows, None).state, Status::Started(0.));
        assert_eq!(series(1, added, &[], None).state, Status::Fresh { again: false });
    }

    #[test]
    fn a_list_shows_the_new_then_the_begun_then_the_rest() {
        let e = |id: i64, added: i64, state: Status, touched: i64| Entry { id, added, state, touched, begun: None };
        let entries = vec![
            e(1, 50, Status::Fresh { again: false }, 0),
            e(2, 10, Status::Watched, 300),
            e(3, 20, Status::Started(0.5), 100),
            e(4, 30, Status::New(1), 0),
            e(5, 40, Status::Started(0.2), 200),
            e(6, 60, Status::Fresh { again: true }, 0),
            e(7, 5, Status::New(3), 0),
            e(8, 15, Status::Watched, 400),
        ];
        let ids = |v: Vec<Entry>| v.into_iter().map(|e| e.id).collect::<Vec<_>>();
        assert_eq!(ids(order(entries.clone(), false)), vec![7, 4, 5, 3, 6, 1]);
        assert_eq!(ids(order(entries, true)), vec![7, 4, 5, 3, 6, 1, 8, 2]);
    }
}

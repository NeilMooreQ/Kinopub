//! Главная: a banner of what is watched now, then shelves — continue
//! watching, new and popular movies and series, 4K. Each shelf loads on its
//! own worker and shows as soon as it comes; art follows, card by card.
use crate::{App, Card, Hero, Shelf, on_ui, with_app};
use kinopub_core::{Client, ContentType, Error, Feed, Item};
use slint::{Model, ModelRc, VecModel};
use std::rc::Rc;

/// The shelves, in order.
const SHELVES: &[(&str, bool, Source)] = &[
    ("Продолжить просмотр", true, Source::Watching),
    ("Сейчас смотрят: фильмы", false, Source::Feed(Feed::Hot, ContentType::Movie)),
    ("Сейчас смотрят: сериалы", false, Source::Feed(Feed::Hot, ContentType::Serial)),
    ("Новые фильмы", false, Source::Feed(Feed::Fresh, ContentType::Movie)),
    ("Новые сериалы", false, Source::Feed(Feed::Fresh, ContentType::Serial)),
    ("Популярные фильмы", false, Source::Feed(Feed::Popular, ContentType::Movie)),
    ("Популярные сериалы", false, Source::Feed(Feed::Popular, ContentType::Serial)),
    ("В 4K", false, Source::Feed(Feed::Fresh, ContentType::FourK)),
];

#[derive(Clone, Copy)]
enum Source {
    /// Series with new episodes, then movies started.
    Watching,
    Feed(Feed, ContentType),
}

/// The models the page shows, kept to fill in art as it comes.
#[derive(Default)]
pub struct Models {
    /// Bumped on every load: late answers of an older load are dropped.
    generation: u64,
    heroes: Option<Rc<VecModel<Hero>>>,
    shelves: Option<Rc<VecModel<Shelf>>>,
    cards: Vec<Rc<VecModel<Card>>>,
}

/// A card's data, off the UI thread.
struct CardData {
    id: i64,
    title: String,
    subtitle: String,
    art: String,
    badge: String,
}

struct HeroData {
    id: i64,
    title: String,
    info: String,
    plot: String,
    art: String,
}

pub fn load(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    ui.set_screen(1);
    ui.set_home_error("".into());
    let mut m = app.home.borrow_mut();
    m.generation += 1;
    let generation = m.generation;
    let heroes = Rc::new(VecModel::<Hero>::default());
    m.cards = SHELVES.iter().map(|_| Rc::new(VecModel::<Card>::default())).collect();
    let shelves = Rc::new(VecModel::from(
        SHELVES
            .iter()
            .zip(&m.cards)
            .map(|((title, wide, _), cards)| Shelf {
                title: (*title).into(),
                wide: *wide,
                loading: true,
                cards: ModelRc::from(cards.clone()),
            })
            .collect::<Vec<_>>(),
    ));
    ui.set_heroes(ModelRc::from(heroes.clone()));
    ui.set_shelves(ModelRc::from(shelves.clone()));
    ui.set_hero_index(0);
    m.heroes = Some(heroes);
    m.shelves = Some(shelves);
    drop(m);

    let worker = |job: Box<dyn FnOnce(&Client, slint::Weak<crate::AppWindow>) + Send>| {
        let (client, weak) = (app.client.clone(), app.ui.clone());
        std::thread::spawn(move || job(&client, weak));
    };
    worker(Box::new(|client, weak| {
        if let Ok(u) = client.user() {
            on_ui(&weak, move |ui| ui.set_user(u.username.into()));
        }
    }));
    // The banner: what is watched most now, movies and series in turn.
    worker(Box::new(move |client, weak| {
        let lists = client.feed(Feed::Hot, ContentType::Movie, 1).and_then(|m| Ok((m, client.feed(Feed::Hot, ContentType::Serial, 1)?)));
        match lists {
            Ok((movies, serials)) => {
                let with_art = |p: &kinopub_core::Page<Item>| p.items.iter().filter(|i| !i.posters.wide.is_empty()).take(3).cloned().collect::<Vec<_>>();
                let (m, s) = (with_art(&movies), with_art(&serials));
                let heroes: Vec<HeroData> = m.iter().zip(&s).flat_map(|(a, b)| [hero(a), hero(b)]).collect();
                on_ui(&weak, move |_| with_app(|app| show_heroes(app, generation, heroes)));
            }
            Err(e) => failed(&weak, e),
        }
    }));
    for (n, (_, wide, source)) in SHELVES.iter().enumerate() {
        let (wide, source) = (*wide, *source);
        worker(Box::new(move |client, weak| match fetch(client, source) {
            Ok(items) => {
                let cards: Vec<CardData> = items.iter().map(|i| card(i, wide)).collect();
                on_ui(&weak, move |_| with_app(|app| show_shelf(app, generation, n, cards)));
            }
            Err(e) => failed(&weak, e),
        }));
    }
}

fn fetch(client: &Client, source: Source) -> kinopub_core::Result<Vec<Item>> {
    match source {
        Source::Watching => {
            let mut items = client.watching_serials()?;
            items.extend(client.watching_movies()?);
            Ok(items)
        }
        Source::Feed(feed, kind) => Ok(client.feed(feed, kind, 1)?.items),
    }
}

/// A lost login goes back to the code; anything else shows over the page.
fn failed(weak: &slint::Weak<crate::AppWindow>, e: Error) {
    on_ui(weak, move |ui| {
        if matches!(e, Error::LoggedOut) {
            with_app(crate::login::start);
        } else {
            ui.set_home_error(format!("Не всё загрузилось: {e}").into());
        }
    });
}

fn show_heroes(app: &Rc<App>, generation: u64, data: Vec<HeroData>) {
    let m = app.home.borrow();
    let Some(model) = m.heroes.clone().filter(|_| m.generation == generation) else { return };
    drop(m);
    for (i, h) in data.into_iter().enumerate() {
        model.push(Hero {
            id: h.id as i32,
            title: h.title.into(),
            info: h.info.into(),
            plot: h.plot.into(),
            art: Default::default(),
            loaded: false,
        });
        let weak = app.ui.clone();
        app.images.load(&h.art, 1920, move |px| {
            on_ui(&weak, move |_| {
                with_app(|app| {
                    let m = app.home.borrow();
                    if m.generation != generation {
                        return;
                    }
                    if let Some(model) = &m.heroes
                        && let Some(mut row) = model.row_data(i)
                    {
                        row.art = slint::Image::from_rgba8(px);
                        row.loaded = true;
                        model.set_row_data(i, row);
                    }
                })
            })
        });
    }
}

fn show_shelf(app: &Rc<App>, generation: u64, n: usize, data: Vec<CardData>) {
    let m = app.home.borrow();
    if m.generation != generation {
        return;
    }
    let (Some(shelves), Some(cards)) = (m.shelves.clone(), m.cards.get(n).cloned()) else { return };
    drop(m);
    let wide = SHELVES[n].1;
    for (i, c) in data.into_iter().enumerate() {
        cards.push(Card {
            id: c.id as i32,
            title: c.title.into(),
            subtitle: c.subtitle.into(),
            art: Default::default(),
            loaded: false,
            progress: 0.,
            badge: c.badge.into(),
        });
        let weak = app.ui.clone();
        // Twice the card's width: sharp on a 150–200 % screen.
        app.images.load(&c.art, if wide { 640 } else { 340 }, move |px| {
            on_ui(&weak, move |_| {
                with_app(|app| {
                    let m = app.home.borrow();
                    if m.generation != generation {
                        return;
                    }
                    if let Some(cards) = m.cards.get(n)
                        && let Some(mut row) = cards.row_data(i)
                    {
                        row.art = slint::Image::from_rgba8(px);
                        row.loaded = true;
                        cards.set_row_data(i, row);
                    }
                })
            })
        });
    }
    if let Some(mut s) = shelves.row_data(n) {
        s.loading = false;
        shelves.set_row_data(n, s);
    }
}

/// «Дом дракона / House of the Dragon» → «Дом дракона».
fn local_title(title: &str) -> &str {
    title.split(" / ").next().unwrap_or(title).trim()
}

fn card(i: &Item, wide: bool) -> CardData {
    let genre = i.genres.first().map(|g| g.title.as_str()).unwrap_or("");
    let subtitle = match (i.year, genre) {
        (0, g) => g.to_string(),
        (y, "") => y.to_string(),
        (y, g) => format!("{y} · {g}"),
    };
    let art = if wide && !i.posters.wide.is_empty() { &i.posters.wide } else { &i.posters.big };
    CardData {
        id: i.id,
        title: local_title(&i.title).to_string(),
        subtitle,
        art: art.clone(),
        badge: if i.new > 0 { format!("+{}", i.new) } else { String::new() },
    }
}

fn hero(i: &Item) -> HeroData {
    let mut info: Vec<String> = vec![];
    if i.year > 0 {
        info.push(i.year.to_string());
    }
    info.extend(i.genres.iter().take(2).map(|g| g.title.clone()));
    if let Some(r) = i.imdb_rating.filter(|r| *r > 0.) {
        info.push(format!("IMDb {r:.1}"));
    }
    HeroData {
        id: i.id,
        title: local_title(&i.title).to_string(),
        info: info.join(" · "),
        plot: i.plot.clone(),
        art: i.posters.wide.clone(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn titles_keep_the_russian_name() {
        assert_eq!(super::local_title("Дом дракона / House of the Dragon"), "Дом дракона");
        assert_eq!(super::local_title("Interstellar"), "Interstellar");
    }
}

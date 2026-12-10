//! The viewer's own lists («Нолан», «С женой: мелодрамы»): what each title
//! of a list is to the viewer now, and the order they show in. The series
//! with new episodes first, then the begun, then the not yet begun (the last
//! put first); the watched at the end, dimmed, only when the list shows them.
//! Nothing leaves a list by itself: the watched are only hidden.
//!
//! Watched means watched since it was put in the list: a film seen before
//! (put there to see again) stays until it is seen again to the end.
use kinopub_core::library::Progress;
use std::collections::HashSet;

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
pub enum State {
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
    pub state: State,
    /// When it was last watched (unix s; 0: not since it was put there):
    /// the begun and the watched go by it.
    pub touched: i64,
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
    let entry = |state, touched| Entry { id, added, state, touched };
    if let Some(t) = rows.iter().filter(|p| finished(p) && p.changed > added).map(|p| p.changed).max() {
        return entry(State::Watched, t);
    }
    if let Some(p) = begun(added, rows) {
        return entry(State::Started(share(p)), p.changed);
    }
    entry(State::Fresh { again: rows.iter().any(|p| p.watched) }, 0)
}

/// A series put in the list at `added`, by its places and its news (none:
/// its episodes not known here). Through when every episode out is watched,
/// the last of them since it was put here (all seen before: not begun, as
/// a film seen before); a new episode brings it back, first.
pub fn series(id: i64, added: i64, rows: &[Progress], news: Option<&News>) -> Entry {
    let entry = |state, touched| Entry { id, added, state, touched };
    let last_watched = rows.iter().filter(|p| p.changed > added).map(|p| p.changed).max().unwrap_or(0);
    if let Some(n) = news.filter(|n| n.new > 0) {
        return entry(State::New(n.new), last_watched);
    }
    if news.is_some_and(|n| n.done) {
        let last = rows.iter().filter(|p| p.watched).max_by_key(|p| (p.season, p.video));
        if let Some(p) = last.filter(|p| finished(p) && p.changed > added) {
            return entry(State::Watched, p.changed);
        }
    }
    if let Some(p) = begun(added, rows) {
        return entry(State::Started(share(p)), p.changed);
    }
    // Episodes not known: what was watched since it was put here is a
    // beginning (how far, not known).
    if news.is_none() && rows.iter().any(|p| p.watched && p.changed > added) {
        return entry(State::Started(0.), last_watched);
    }
    entry(State::Fresh { again: rows.iter().any(|p| p.watched) }, 0)
}

/// The order a list shows: new episodes (the most first), the begun (the
/// last watched first), the not begun (the last put first); the watched
/// last (the last watched first), only when the list shows them. Ties keep
/// the order given.
pub fn order(mut entries: Vec<Entry>, show_watched: bool) -> Vec<Entry> {
    use std::cmp::Reverse;
    if !show_watched {
        entries.retain(|e| e.state != State::Watched);
    }
    entries.sort_by_key(|e| match e.state {
        State::New(n) => (0, Reverse(n as i64), Reverse(e.added)),
        State::Started(_) => (1, Reverse(e.touched), Reverse(e.added)),
        State::Fresh { .. } => (2, Reverse(e.added), Reverse(0)),
        State::Watched => (3, Reverse(e.touched), Reverse(e.added)),
    });
    entries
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
        assert_eq!(film(1, added, &[]).state, State::Fresh { again: false });
        // Part-way (even from before it was put in): begun, how far.
        assert_eq!(film(1, added, &[row(0, 1, 3600, 7200, false, 900)]).state, State::Started(0.5));
        // At 90 % in the player, or marked by hand (the place at the end).
        assert_eq!(film(1, added, &[row(0, 1, 6500, 7200, true, 1100)]), Entry { id: 1, added, state: State::Watched, touched: 1100 });
        assert_eq!(film(1, added, &[row(0, 1, 7200, 7200, true, 1100)]).state, State::Watched);
        // Duration not known: the mark is enough.
        assert_eq!(film(1, added, &[row(0, 1, 0, 0, true, 1100)]).state, State::Watched);
    }

    #[test]
    fn a_film_seen_before_stays_until_seen_again() {
        let added = 1000;
        let before = row(0, 1, 7000, 7200, true, 500);
        assert_eq!(film(1, added, &[before.clone()]).state, State::Fresh { again: true });
        // kino.pub's own mark (changed 0): seen before too.
        assert_eq!(film(1, added, &[row(0, 1, 0, 7200, true, 0)]).state, State::Fresh { again: true });
        // Begun again (the player keeps the mark while it plays): part-way.
        assert_eq!(film(1, added, &[row(0, 1, 1800, 7200, true, 1200)]).state, State::Started(0.25));
        // Opened and closed at once: still not begun.
        assert_eq!(film(1, added, &[row(0, 1, 0, 7200, true, 1200)]).state, State::Fresh { again: true });
        // To the end again: watched.
        assert_eq!(film(1, added, &[row(0, 1, 7100, 7200, true, 1300)]).state, State::Watched);
    }

    #[test]
    fn a_series_comes_back_first_with_a_new_episode() {
        let added = 1000;
        let news = |new: usize, done: bool| News { new, next: None, done, air: None };
        let rows = [row(1, 1, 2500, 2600, true, 1100), row(1, 2, 2550, 2600, true, 1200)];
        // Every episode out seen since it was put here: through.
        assert_eq!(series(1, added, &rows, Some(&news(0, true))), Entry { id: 1, added, state: State::Watched, touched: 1200 });
        // One more came out: new, first.
        assert_eq!(series(1, added, &rows, Some(&news(1, false))).state, State::New(1));
        // All seen before it was put here: not begun (seen before).
        let before = [row(1, 1, 2500, 2600, true, 100), row(1, 2, 2550, 2600, true, 200)];
        assert_eq!(series(1, added, &before, Some(&news(0, true))).state, State::Fresh { again: true });
        // An episode part-way: begun.
        let part = [row(1, 1, 1300, 2600, false, 1100)];
        assert_eq!(series(1, added, &part, Some(&news(0, false))).state, State::Started(0.5));
        // Episodes not known: watched since, a beginning.
        assert_eq!(series(1, added, &rows, None).state, State::Started(0.));
        assert_eq!(series(1, added, &[], None).state, State::Fresh { again: false });
    }

    #[test]
    fn a_list_shows_the_new_then_the_begun_then_the_rest() {
        let e = |id: i64, added: i64, state: State, touched: i64| Entry { id, added, state, touched };
        let entries = vec![
            e(1, 50, State::Fresh { again: false }, 0),
            e(2, 10, State::Watched, 300),
            e(3, 20, State::Started(0.5), 100),
            e(4, 30, State::New(1), 0),
            e(5, 40, State::Started(0.2), 200),
            e(6, 60, State::Fresh { again: true }, 0),
            e(7, 5, State::New(3), 0),
            e(8, 15, State::Watched, 400),
        ];
        let ids = |v: Vec<Entry>| v.into_iter().map(|e| e.id).collect::<Vec<_>>();
        assert_eq!(ids(order(entries.clone(), false)), vec![7, 4, 5, 3, 6, 1]);
        assert_eq!(ids(order(entries, true)), vec![7, 4, 5, 3, 6, 1, 8, 2]);
    }
}

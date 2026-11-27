//! kp: kinopub-core from the console.
//!
//!   kp login                     log in with a code (kino.pub/device)
//!   kp logout
//!   kp user                      the account and its subscription
//!   kp fresh|hot|popular [kind]  a list (kind: movie by default, serial, 4k…)
//!   kp search <text> [kind]
//!   kp item <id>                 a title with its seasons and streams
//!   kp watching                  series with new episodes, started movies
//!   kp raw <path> [k=v…]         the API's JSON as it is
//!   kp sync [kind]               the catalog into the library (all kinds)
//!   kp find <text>               search the library
use kinopub_core::{Client, ContentType, Error, Feed, Item, Poll, store::CredentialStore};
use std::{process::ExitCode, time::Duration};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("kp: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), Error> {
    let client = Client::new(Box::new(CredentialStore::default()))?;
    let arg = |i: usize| args.get(i).map(String::as_str);
    let kind = |i: usize| arg(i).and_then(ContentType::parse);
    match arg(0).unwrap_or("") {
        "login" => login(&client),
        "logout" => {
            client.logout()?;
            println!("Logged out.");
            Ok(())
        }
        "user" => {
            let u = client.user()?;
            println!(
                "{} · subscription {} · {:.0} days left",
                u.username,
                if u.subscription.active { "active" } else { "inactive" },
                u.subscription.days.unwrap_or(0.)
            );
            Ok(())
        }
        f @ ("fresh" | "hot" | "popular") => {
            let feed = match f {
                "fresh" => Feed::Fresh,
                "hot" => Feed::Hot,
                _ => Feed::Popular,
            };
            let page = client.feed(feed, kind(1).unwrap_or(ContentType::Movie), 1)?;
            for i in &page.items {
                println!("{}", line(i));
            }
            println!("— page {} of {}", page.pagination.current, page.pagination.total);
            Ok(())
        }
        "search" => {
            let text = arg(1).ok_or_else(|| Error::Format("kp search <text>".into()))?;
            for i in client.search(text, kind(2), 1)?.items {
                println!("{}", line(&i));
            }
            Ok(())
        }
        "item" => {
            let id = arg(1).and_then(|s| s.parse().ok()).ok_or_else(|| Error::Format("kp item <id>".into()))?;
            show(&client.item(id)?);
            Ok(())
        }
        "watching" => {
            println!("Series with new episodes:");
            for i in client.watching_serials()? {
                println!("  {} · new: {}", line(&i), i.new);
            }
            println!("Started movies:");
            for i in client.watching_movies()? {
                println!("  {}", line(&i));
            }
            Ok(())
        }
        "sync" => {
            let lib = library()?;
            let stop = std::sync::atomic::AtomicBool::new(false);
            let mut report = |kind: &str, page: u32, pages: u32| eprint!("\r{kind}: {page}/{pages}   ");
            match arg(1) {
                Some(kind) => kinopub_core::sync::sync_kind(&client, &lib, kind, &stop, &mut report)?,
                None => kinopub_core::sync::sync_all(&client, &lib, &stop, &mut report)?,
            }
            eprintln!();
            println!("{} titles in the library", lib.count());
            Ok(())
        }
        "find" => {
            let text = args[1..].join(" ");
            let t = std::time::Instant::now();
            let found = library()?.search(&text, 20);
            for i in &found {
                println!("{}", line(i));
            }
            println!("— {} in {:?}", found.len(), t.elapsed());
            Ok(())
        }
        "raw" => {
            let path = arg(1).ok_or_else(|| Error::Format("kp raw <path> [k=v…]".into()))?;
            let query: Vec<(&str, String)> =
                args[2..].iter().filter_map(|a| a.split_once('=')).map(|(k, v)| (k, v.to_string())).collect();
            let v = client.get_json(path, &query)?;
            println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            Ok(())
        }
        _ => {
            println!("kp login | logout | user | fresh|hot|popular [kind] | search <text> [kind] | item <id> | watching | raw <path> [k=v…]");
            Ok(())
        }
    }
}

fn login(client: &Client) -> Result<(), Error> {
    let code = client.start_login()?;
    println!("Open {} and enter the code: {}", code.verification_uri, code.user_code);
    loop {
        std::thread::sleep(Duration::from_secs(code.interval));
        if let Poll::Done = client.poll_login(&code)? {
            break;
        }
    }
    let host = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows".into());
    if let Err(e) = client.notify_device(&format!("Kinopub · {host}"), std::env::consts::ARCH, "Windows") {
        eprintln!("kp: the device was not named: {e}");
    }
    let u = client.user()?;
    println!("Logged in as {}.", u.username);
    Ok(())
}

fn line(i: &Item) -> String {
    let rating = i.imdb_rating.or(i.kinopoisk_rating).map(|r| format!(" · ★{r:.1}")).unwrap_or_default();
    format!("{:>7}  {} ({}) · {}{}", i.id, i.title, i.year, i.kind, rating)
}

fn show(i: &Item) {
    println!("{}", line(i));
    println!("  {}", i.genres.iter().map(|g| g.title.as_str()).collect::<Vec<_>>().join(", "));
    println!("  poster: {}", i.posters.big);
    if !i.posters.wide.is_empty() {
        println!("  wide: {}", i.posters.wide);
    }
    println!("  {}", i.plot.chars().take(200).collect::<String>());
    let video = |v: &kinopub_core::Video, indent: &str| {
        let q: Vec<_> = v.files.iter().map(|f| f.quality.as_str()).collect();
        let audio: Vec<_> = v.audios.iter().filter_map(|a| a.author.as_ref().map(|x| x.title.as_str())).collect();
        println!(
            "{indent}{:>2}. {} · {} min · {} · watched {} at {}s · audio: {}",
            v.number,
            v.title,
            v.duration / 60,
            q.join("/"),
            v.watched,
            v.watching.time,
            audio.join(", ")
        );
        if let Some(f) = v.files.first() {
            println!("{indent}    hls4: {}", f.url.hls4);
        }
    };
    for s in &i.seasons {
        println!("  Season {} · {} episodes", s.number, s.episodes.len());
        for e in s.episodes.iter().take(3) {
            video(e, "    ");
        }
    }
    for v in &i.videos {
        video(v, "  ");
    }
}

/// The app's library (%LOCALAPPDATA%\Kinopub\library.db).
fn library() -> Result<kinopub_core::library::Library, Error> {
    let dir = std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, std::path::PathBuf::from).join("Kinopub");
    kinopub_core::library::Library::open(&dir.join("library.db"))
}

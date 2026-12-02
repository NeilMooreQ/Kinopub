# Kinopub

Неофициальное приложение [kino.pub](https://kino.pub) для Windows и macOS в духе Apple TV: главная с баннерами и полками, каталог и поиск, страницы фильмов и сериалов с актёрами, плеер на mpv с выбором озвучки, субтитров и качества, «картинка в картинке», предзагрузка серий на диск. Нужна подписка kino.pub.

## Скачать

Последняя версия — в [Releases](https://github.com/NeilMooreQ/Kinopub/releases/latest): файл `KinopubSetup.exe`. Установщик скачивает программу из того же релиза, ставит её только для вас (без прав администратора) в `%LOCALAPPDATA%\Programs\Kinopub` и добавляет ярлыки.

Файлы не подписаны сертификатом, поэтому Windows может показать окно SmartScreen «Неизвестный издатель»: «Подробнее» → «Выполнить в любом случае».

**Требования:** Windows 10/11 x64.

### macOS

В том же релизе — `Kinopub-macOS-arm64.zip` (Mac на Apple silicon, macOS 12 и новее): распакуйте и перенесите Kinopub в «Программы». Приложение не подписано сертификатом Apple, поэтому при первом запуске macOS его остановит: «Системные настройки» → «Конфиденциальность и безопасность» → «Всё равно открыть» (или `xattr -dr com.apple.quarantine /Applications/Kinopub.app` в Терминале).

На Mac закрытие окна прячет его (фильм играет дальше); вернуть — иконкой в строке меню или в Dock, выйти — «Выход» там же или ⌘Q. Обновляется Kinopub на Mac пока вручную: скачайте новый архив из Releases.

## Обновления

Kinopub сам проверяет этот репозиторий раз в несколько часов, тихо скачивает новую версию и ставит её к следующему запуску. Файлы сверяются по размеру и SHA-256 из GitHub; старая версия сохраняется рядом и возвращается, если новая не запустится.

## Данные и удаление

Библиотека, настройки и кэш хранятся в `%LOCALAPPDATA%\Kinopub` (на Mac — `~/Library/Application Support/Kinopub`), вход в kino.pub — в диспетчере учётных данных Windows (на Mac — в связке ключей). Удалить программу: «Параметры» → «Приложения» → Kinopub; там же можно удалить и данные.

## Разработка

kino.pub for Windows and macOS, in the manner of the Apple TV app: Rust, Slint, libmpv.
What differs per system lives in `crates/app/src/{chrome,tray,shell,sound}.rs` (Windows) and
`crates/app/src/mac/` (macOS); the rest is shared.

- `crates/kinopub-core` — the device login, the token (Windows Credential Manager), the API, its models. No UI.
- `crates/kp` — a console over the core: `kp login`, `kp fresh serial`, `kp item <id>`, `kp raw <path> k=v`.
- `crates/app` — the app (`kinopub.exe`).

### libmpv

The player needs `libmpv-2.dll` in `vendor/mpv/` (not in git); the build copies it next to the exe.
Taken from the `mpv-dev-x86_64-<date>-git-<hash>.7z` of
[shinchiro/mpv-winbuild-cmake](https://github.com/shinchiro/mpv-winbuild-cmake/releases)
(the Windows builds mpv.io links to); check its SHA-256 against the release's digest.

### macOS

`brew install mpv dylibbundler`, then `scripts/macos-app.sh [--install] [--zip]`: the release
build as `target/release/Kinopub.app`, with libmpv and every library it needs in
`Contents/Frameworks` (a plain `cargo run -p kinopub` takes Homebrew's libmpv). The installer crate
is Windows' only: build with `-p kinopub` on a Mac.

### Switches for checks

`KINOPUB_OPEN=<id>` opens a title at start, `KINOPUB_PLAY=1` plays it, `KINOPUB_MUTE=1` silences mpv,
`KINOPUB_MPV_LOG=<file>` writes mpv's log, `KINOPUB_SHOT=<png>` (after `KINOPUB_SHOT_AFTER` s, scrolled
`KINOPUB_SHOT_SCROLL` px) saves the window and quits; in the player it saves the frame as drawn and,
beside it, mpv's own picture of the decoded frame.

Релиз: `powershell -File scripts\release.ps1 -Version X.Y.Z -Notes "…"` или `scripts/release.sh X.Y.Z "…"` на Mac — тесты, версия, коммит и тег; по тегу GitHub Actions (`.github/workflows/release.yml`) собирает файлы для Windows и macOS и публикует релиз.

## Лицензии

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)

Интерфейс сделан на [Slint](https://slint.dev) (Slint Royalty-free Desktop, Mobile, and Web Applications License 2.0). Видео играет [mpv](https://mpv.io) (`libmpv-2.dll`, сборка [shinchiro/mpv-winbuild-cmake](https://github.com/shinchiro/mpv-winbuild-cmake), GPL-2.0-or-later). Шрифт [Inter](https://github.com/rsms/inter) (SIL Open Font License 1.1).

Сведения о фильмах и сериалах дополняют IMDb, Wikidata, Cinemeta и [TMDB](https://www.themoviedb.org). This product uses the TMDB API but is not endorsed or certified by TMDB.

Код — GPL-3.0-only (`LICENSE`), сторонние части — `THIRD_PARTY.md`.

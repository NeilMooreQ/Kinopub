# Kinopub

Неофициальное приложение [kino.pub](https://kino.pub) для Windows в духе Apple TV: главная с баннерами и полками, каталог и поиск, страницы фильмов и сериалов с актёрами, плеер на mpv с выбором озвучки, субтитров и качества, «картинка в картинке», предзагрузка серий на диск. Нужна подписка kino.pub.

Здесь публикуются готовые сборки. Исходный код в этом репозитории не хранится.

## Скачать

Последняя версия — в [Releases](https://github.com/NeilMooreQ/Kinopub/releases/latest): файл `KinopubSetup.exe`. Установщик скачивает программу из того же релиза, ставит её только для вас (без прав администратора) в `%LOCALAPPDATA%\Programs\Kinopub` и добавляет ярлыки.

Файлы не подписаны сертификатом, поэтому Windows может показать окно SmartScreen «Неизвестный издатель»: «Подробнее» → «Выполнить в любом случае».

**Требования:** Windows 10/11 x64.

## Обновления

Kinopub сам проверяет этот репозиторий раз в несколько часов, тихо скачивает новую версию и ставит её к следующему запуску. Файлы сверяются по размеру и SHA-256 из GitHub; старая версия сохраняется рядом и возвращается, если новая не запустится.

## Данные и удаление

Библиотека, настройки и кэш хранятся в `%LOCALAPPDATA%\Kinopub`, вход в kino.pub — в диспетчере учётных данных Windows. Удалить программу: «Параметры» → «Приложения» → Kinopub; там же можно удалить и данные.

## Лицензии

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)

Интерфейс сделан на [Slint](https://slint.dev) (Slint Royalty-free Desktop, Mobile, and Web Applications License 2.0). Видео играет [mpv](https://mpv.io) (`libmpv-2.dll`, сборка [shinchiro/mpv-winbuild-cmake](https://github.com/shinchiro/mpv-winbuild-cmake), GPL-2.0-or-later). Шрифт [Inter](https://github.com/rsms/inter) (SIL Open Font License 1.1).

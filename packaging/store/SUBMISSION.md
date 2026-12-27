# Microsoft Store submission: DepthPaper

Everything to paste into Partner Center. `check-listing.py` checks the lengths of the fields,
`make-pictures.py` draws the pictures. This file describes 1.1.4,
the second update. Public before it: 1.1.1 and 1.1.2 (both 2026-12-26). 1.0.0 and 1.1.0 were
withdrawn before they became public, 1.1.3 was never submitted.

## 1. Product (reserved 2026-12-24)

| Partner Center | Value |
| --- | --- |
| Product name | DepthPaper |
| Store ID | 9PCT0KV8XMG7, https://apps.microsoft.com/detail/9PCT0KV8XMG7 |
| Package/Identity/Name | RotorlashLabs.DepthPaper |
| Package/Identity/Publisher | CN=0EB9C82F-5B55-416E-AF5F-023ED1301555 |
| Package/Properties/PublisherDisplayName | Rotorlash Labs |
| Package family name | RotorlashLabs.DepthPaper_5mfc7h91dnj4r |

These values are in `packaging/StoreIdentity.json` (they are public: every installed package
carries them). The name must be submitted within three months of the reservation.

## 2. Pricing and availability

Free · all markets · public · as soon as certified.

## 3. Properties

| Field | Value |
| --- | --- |
| Category | Personalization → Wallpaper + lock screens |
| Personal information | Yes: the camera sees the user, although nothing is saved or sent |
| Privacy policy URL | https://nauroman.github.io/depthpaper/privacy.html |
| Website | https://nauroman.github.io/depthpaper/ |
| Support contact | https://github.com/nauroman/depthpaper/issues |
| Product declarations | Tick "generative AI features": a network paints what was hidden in the photo. Leave the accessibility box unchecked: not tested. The rest as it is |
| System requirements | Minimum: 8 GB of memory, DirectX 12 with feature level 11. Recommended: mouse, camera, 16 GB of memory, 4 GB of video memory |

## 4. Age ratings (IARC questionnaire)

All other app types (utility). Answer **No** to everything: violence, sexuality, gambling, drugs,
language, purchases, location sharing, personal-info sharing, contact between users, web browser.

## 5. Packages

`packaging\build-store.ps1` makes `dist\DepthPaper_<version>_x64.msix`, about 800 MB: drag it into
the page. It is unsigned on purpose, the Store signs it. Device families: Desktop only.

## 6. Store listing: English (United States)

**Product name**
DepthPaper

**Short description** (≤ 270)
Gives the photo on your desktop real depth. Move your head and look around the trees, houses and people in it, as if the screen were a window. Uses your webcam or just the mouse. Works offline.

**Description** (≤ 10000)
DepthPaper turns your wallpaper into a window. Move your head to the side, and you see a little more of what is behind the tree, the house or the person in the photo. Near things move more than far ones, as they do in real life.

WORKS WITH THE WALLPAPER YOU ALREADY HAVE
• Any photo works. Something close with something far behind it works best.
• DepthPaper prepares each photo once. It measures how far away everything is, and paints what was hidden behind the things in front.
• Change the wallpaper in Windows as usual, or let a slideshow do it: DepthPaper prepares the new photo by itself.
• Every monitor has its own photo and its own view.

FOLLOWS YOUR HEAD, OR THE MOUSE
• With a webcam, the picture follows your head. Blinking or glancing aside doesn't move it.
• Without one, or if you would rather not use it, the picture follows the mouse. You choose at the first start and can change it at any time.

STAYS OUT OF THE WAY
• Your icons, taskbar and windows stay as they are.
• When windows cover the desktop, the PC is locked or the screens are off, DepthPaper stops drawing and turns the camera off.
• It pauses while other programs keep the PC busy, and goes on by itself. A card on the desktop says so, and you can switch this off.
• A small icon near the clock has everything: the settings, the camera, opening when you sign in.
• In the settings you choose how far the picture moves with your head, how softly it moves and how deep it is.
• Your own wallpaper is never changed. Quit DepthPaper and it is there again.

PRIVATE
• Camera pictures are looked at on your PC and forgotten at once. They are never saved or sent.
• DepthPaper never connects to the internet. No account, no analytics, no advertising.

GOOD TO KNOW
• A new photo takes about a minute to prepare on a fast PC with a graphics card, and several minutes on a PC without one. A card on the desktop shows how long it still takes. After that the photo opens within seconds.
• The depth comes from movement: both eyes see the same picture, so you don't need 3D glasses.
• It follows one viewer, the nearest one.
• What was hidden in the photo is painted by an AI model on your PC, so some edges may look odd, especially around thin things such as wires. If it paints something it shouldn't, tell us: github.com/nauroman/depthpaper/issues
• The app takes about 1 GB, because its neural networks work on your PC, and up to 130 MB for each of the last 12 photos.

DepthPaper is free and open source: github.com/nauroman/depthpaper

**What's new in this version** (≤ 1500)
• When the picture pauses because other programs keep the PC busy, a small card on the desktop now says so.
• You can switch this pause off in the menu of the icon near the clock, not only in the settings.
• The menu and the settings window show which version you have.

**Product features** (≤ 20, each ≤ 200)
- Gives the wallpaper you already have real depth
- Follows your head with a webcam, or the mouse without one
- Blinking and glancing aside don't move the picture
- Every monitor has its own photo and its own view
- Prepares a new wallpaper or slideshow picture by itself
- Stops drawing and turns the camera off when the desktop is covered
- Pauses while other programs keep the PC busy
- Works offline: nothing leaves your PC, no account, no analytics
- Free and open source

**Search terms** (≤ 7, each ≤ 30)
3D wallpaper · live wallpaper · parallax · depth · head tracking · desktop background · personalization

**Copyright and trademark info**
© 2026 nauroman

**Additional license terms**
MIT License: https://github.com/nauroman/depthpaper/blob/main/LICENSE

**Developed by**
nauroman

**Screenshots** (desktop, PNG, 1920×1080): `screenshots/en-1` to `en-4`, with these captions:
- The same wallpaper from the left and from the right
- Everything is in one small menu near the clock
- The first start: the camera or the mouse
- How DepthPaper prepares a photo on your PC

**Store logos**
9:16 poster art: `images/PosterArt-1440x2160.png`; 1:1 box art: `images/BoxArt-1080x1080.png`;
1:1 app tile icon: `images/StoreLogo-300x300.png`; 16:9 super hero art: `images/HeroArt-1920x1080.png`.

## 7. Store listing: Russian (Russia)

**Название продукта**
DepthPaper

**Краткое описание** (≤ 270)
Придаёт фотографии на рабочем столе настоящую глубину. Двигайте головой и заглядывайте за деревья, дома и людей, как будто экран стал окном. Следит за вами через веб-камеру или просто за мышью. Работает без интернета.

**Описание** (≤ 10000)
DepthPaper превращает обои в окно. Сдвиньте голову в сторону, и станет видно немного больше того, что находится за деревом, домом или человеком на фотографии. Близкие предметы сдвигаются сильнее далёких, как в жизни.

РАБОТАЕТ С ВАШИМИ ОБОЯМИ
• Подойдёт любая фотография. Лучше всего видно глубину, когда что-то стоит близко, а что-то далеко позади.
• Каждая фотография готовится один раз: DepthPaper определяет, насколько далеко каждый предмет, и дорисовывает то, что было за ним скрыто.
• Меняйте обои в Windows как обычно или включите слайд-шоу: новую фотографию DepthPaper подготовит сам.
• У каждого монитора своя фотография и свой вид.

СЛЕДУЕТ ЗА ГОЛОВОЙ ИЛИ ЗА МЫШЬЮ
• С веб-камерой картинка следует за вашей головой. Моргание и взгляд в сторону её не сдвигают.
• Нет камеры или не хочется её включать? Картинка будет следовать за мышью. Вы выбираете при первом запуске и можете передумать в любой момент.

НЕ МЕШАЕТ
• Значки, панель задач и окна остаются на своих местах.
• Когда окна закрывают рабочий стол, компьютер заблокирован или экраны погасли, DepthPaper перестаёт рисовать и выключает камеру.
• Когда другие программы сильно загружают компьютер, картинка замирает, а потом сама продолжает. Об этом говорит карточка на рабочем столе, а паузу можно отключить.
• Всё управление в маленьком значке возле часов: настройки, камера, запуск при входе в Windows.
• В настройках вы выбираете, насколько далеко и насколько плавно картинка сдвигается вслед за головой и насколько она глубокая.
• Ваши обои не меняются. Закройте DepthPaper, и они снова на месте.

НИЧЕГО НЕ ОТПРАВЛЯЕТ
• Снимки с камеры обрабатываются на вашем компьютере и сразу забываются. Они не сохраняются и никуда не отправляются.
• DepthPaper не подключается к интернету. Без учётной записи, аналитики и рекламы.

ПОЛЕЗНО ЗНАТЬ
• На быстром компьютере с видеокартой новая фотография готовится около минуты, без видеокарты несколько минут. Сколько осталось, видно на рабочем столе. Потом фотография открывается за секунды.
• Глубина возникает от движения: оба глаза видят одну картинку, поэтому 3D-очки не нужны.
• DepthPaper следит за одним зрителем, самым близким.
• Скрытое на фотографии дорисовывает нейросеть на вашем компьютере, поэтому некоторые края могут выглядеть странно, особенно у тонких предметов вроде проводов. Если она нарисовала что-то неподходящее, напишите нам: github.com/nauroman/depthpaper/issues
• Приложение занимает около 1 ГБ, потому что его нейросети работают на вашем компьютере, и ещё до 130 МБ на каждую из 12 последних фотографий.

DepthPaper бесплатен, исходный код открыт: github.com/nauroman/depthpaper

**Что нового в этой версии** (≤ 1500)
• Когда картинка замирает, потому что другие программы загрузили компьютер, об этом говорит небольшая карточка на рабочем столе.
• Эту паузу теперь можно отключить и в меню значка возле часов, а не только в настройках.
• В меню и в окне настроек видно, какая у вас версия.

**Функции продукта** (≤ 20, каждая ≤ 200)
- Придаёт глубину обоям, которые у вас уже есть
- Следует за головой через веб-камеру или за мышью без неё
- Моргание и взгляд в сторону не сдвигают картинку
- У каждого монитора своя фотография и свой вид
- Сам готовит новые обои и картинки слайд-шоу
- Перестаёт рисовать и выключает камеру, когда рабочий стол закрыт
- Встаёт на паузу, когда компьютер сильно загружен
- Работает без интернета: ничего не отправляет, без учётной записи и аналитики
- Бесплатно, исходный код открыт

**Ключевые слова** (≤ 7, каждое ≤ 30)
3D обои · живые обои · параллакс · глубина · рабочий стол · фон рабочего стола · персонализация

**Скриншоты**: `screenshots/ru-1` to `ru-4`, with these captions:
- Одни и те же обои слева и справа
- Всё управление в маленьком меню возле часов
- Первый запуск: камера или мышь
- Как DepthPaper готовит фотографию на вашем компьютере

Copyright, license terms, "Developed by" and the store logos are the same as in English.

## 8. Notes for certification

```
DepthPaper is an open-source, full-trust Win32 app (Rust, Direct3D 12) packaged as MSIX. It draws the user's own desktop wallpaper with depth, in a window between the wallpaper and the desktop icons. It has no main window: a keycap icon in the notification area (it may be under the ^ arrow) opens its menu.

How to test (no webcam, account or internet connection is needed):
1. The desktop needs a picture as wallpaper, such as the Windows default one. On a plain-colour desktop DepthPaper only shows its menu and waits for a picture.
2. Launch DepthPaper from Start. It asks one question: choose "Follow the mouse pointer".
3. Wait while it prepares the wallpaper. A card at the bottom of the desktop (Win+D) shows the percentage and the time left, and so does the first line of the menu: "preparing your picture, 40 %". This runs neural networks on the PC and is done once per picture: about a minute with a graphics card, about 5 minutes on 4 processor cores without one, longer on a slow virtual machine. The app is not frozen during this time; the ordinary wallpaper stays visible.
4. The menu then says "following the mouse". Show the desktop (Win+D) and move the mouse slowly from side to side: near things in the picture move more than far ones. "Settings..." opens a window with sliders for how deep the picture is and how softly it moves.
   If the menu says "paused, the PC is busy" and a card on the desktop says "DepthPaper is paused: the processor is busy", other programs have used 85 % or more of the processor or the graphics card for 5 seconds: the picture goes on when they are done. "Pause While the PC Is Busy" in the menu switches this off.
5. With a webcam: choose "Follow My Head (Camera)" in the menu and allow the camera when Windows asks. Sit in front of it, show the desktop and move your head to the side. If the camera is not allowed or missing, the menu says so and the picture follows the mouse.
6. "Quit DepthPaper" in the menu ends it. The ordinary wallpaper, which DepthPaper never changes, is visible again.

Opening at sign-in: the startup task is off in the package. The question at the first start has a box "Open DepthPaper when I sign in" (ticked, the user can untick it), and the menu has "Open at Sign-in".

Restricted capability runFullTrust: DepthPaper is a Win32 desktop app. Full trust is used only to (a) place its window behind the desktop icons, (b) read the current wallpaper and the position of the mouse pointer, (c) show a notification-area icon, and (d) run its networks on the graphics card with ONNX Runtime and DirectML. It runs at the user's normal privilege level, installs no drivers or services, uses no keyboard or mouse hook and does not read the screen.

Capability webcam: used only if the user chooses the camera, to find where the user's eyes are in front of the screen. Pictures are processed in memory on the PC and discarded; nothing is saved or sent. The camera is off while the desktop is covered, the PC is locked or the screens are off.

Network: DepthPaper makes no network requests. Its neural networks are inside the package, which is why it is about 800 MB. "Privacy Policy" and "About DepthPaper" in the menu open its website in the default browser.

Source code and privacy policy: https://github.com/nauroman/depthpaper and https://nauroman.github.io/depthpaper/privacy.html
```

## 9. After certification

1. In `docs/index.html` change `data-store="soon"` to `data-store="live"`; add the Store badge to `README.md` and change its "Install".
2. Install the public build and check the first start, the camera, opening at sign-in and uninstalling.

## 10. Updates

1. Raise `version` in `Cargo.toml`, run `cargo test --release`, run `packaging\build-store.ps1`.
2. Partner Center → DepthPaper → **Start update**: replace the package, write "What's new" in both languages, and submit. (A first submission leaves "What's new" empty.)

The Store updates the app on every PC. DepthPaper closes for that and opens again by itself.

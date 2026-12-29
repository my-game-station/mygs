# MyGS design standards

The rules for every screen of MyGS on desktop, phone and TV. The principles behind them are in
[what MyGS is for](PRODUCT_SPEC.md), the behaviour in [features](FEATURES.md).

## 1. Principles

1. **One layout, controller first.** One responsive layout for controller, keyboard, mouse and touch; fullscreen changes the space, not the navigation model.
2. **Every screen opens on its main action.** Never on Back or Close.
3. **One place per choice.** Defaults in Settings; per-game changes in the game panel; nothing twice. The one exception is the play overlay (section 13c).
4. **Status lives where it belongs.** On the game, the download row or the device, not in pop-ups.
5. **Terse.** No explanatory sentences on screens. Help appears in the hint footer for the focused item.
6. **Motion tells a story.** Elements move and return where they came from; nothing simply appears or disappears; the same pattern on every page.
7. **Plain words.** No raw ids, paths, slugs or engine terms outside Advanced and diagnostics.

## 2. Structure

- **Window.** MyGS draws its own bar at the top, 64 px: the accounts and the bell at its start, the tabs in the window's middle, Full screen, Exit MyGS and the window's buttons at its end. It has native drag, double-click maximise, minimise, maximise/restore and edge resize. Window controls stay available while a dialog is open. Closing the window never stops the host.
- **Status line.** At the start of the bar at the bottom, beside the refresh button, stands one muted line. Idle with a host online it is empty; with none it says "No device online". A host that comes online or goes offline shows by name for 4 seconds ("Den is online", "Deck went offline", in the warning colour for offline), but not those already there at start. While background work runs it names that work with a small spinner instead of the dot: Refreshing library, Syncing Steam library, Finding game information · 42 of 150, Checking for updates, Downloading 2 games · 42%, Uploading saves; with several, the most recent and "+1". When work ends, a short result shows for 4 seconds (Library updated, 3 updates available), a failure in the warning colour, then the line empties again. Short results of the person's own actions (Saving…, Saved, Settings saved, Den is paired) show there too; there is no corner message. Text changes cross-fade (none under reduced motion). A press opens Notifications; the controller uses the Notifications button. It is read from state the app already has and polls nothing of its own.
- **Bell:** after the accounts. Banners grow from it; no mute button: sounds are switched in Settings.
- **Top navigation:** icon tabs Settings, Library, Downloads, Devices, Store; Library opens by default. A tab says its name while it is open, focused or under the pointer, and nothing before it moves. A travelling indicator follows the active tab.
- **Accounts:** avatars at the start of the bar, each with its store's mark and a dot when it needs its person. Three and more lie on each other and open for the pointer and the pad. A press opens the account's menu; the plus, or Sign in while nobody is, lists the stores without an account.
- **Hint footer** (42 px): refresh and the status line, then button hints for the active controller family (Xbox or PlayStation glyphs), and help for the focused item. Hints switch without reflowing content. In mouse mode only search (`/`) and shortcut help (`?`) are shown. The MyGS logo stands at its end and is no button.

## 3. Screens

| Screen | Holds | Opens on |
| --- | --- | --- |
| First open | One step in the middle of the whole window: title, at most one line, what it is about, two buttons. No tabs; the steps are dots under it, the long one is where it stands. X at the top right leaves it for good; B goes one page back | The main action, a command on Copy, the key for covers on the button that opens its page |
| Library | Selected game title (28 px, no line under it) on the left; Favorites (one press shows only them), add, inline search and Filter & sort on the right; a grid of game tiles, each cover with one pointer-only button (Download, Pause, Resume or Retry) when it applies and its tags: the store marks bottom left, with no pill behind one store and one see-through pill behind two, no host and no host count on the cover, and only the game's title under the cover: no store, Playing on or Recently played line, Offline top left; a running game's cover carries the breathing green Playing ring, a status mark and not focus; Installed before Not installed | The remembered tile, else the first |
| Game page | Banner, cover, title, status chips, host, primary action; under the banner the game's trophies, no tab bar | Resume, Play, Install or Update, in that order |
| Game panel | Floats over the game page from Y or More; icon tabs Display (with the play overlay's Stream, Sound and Controls rows for this game), Compatibility, Saves, one tab named after the game's source for its own sections, Maintenance, Advanced, About, each shown only when it has rows for that game | The first tab's first row |
| Downloads | Status line; one card for a new version of MyGS while there is one, with the app icon, an accent ground from its side and the accent glow; Active (what downloads, is paused or needs you); Queued (drag a card or press LT and RT to reorder); Finished with Clear | The new version, else the first active row |
| Devices | Two shelves of cards of one size: the controllers of this device and of online trusted devices with their traced drawings, those elsewhere dimmed, above them the controller that plays on another device, with Leave; then this device and its group. Add device and More at the end of the title. Alone, nearby devices are under them | The first controller, else this device |
| Store | Categories: five large buttons in colour, then Recommended as cards. A recomp, emulator or extension in a list is a card on its side: its own picture fills the start, round with the card and straight beside the words, then its name, its game or what it does, and its platform, type and state; a picture with see-through corners stands whole on a quiet ground. Covers are for games only, with the platform's logo at the bottom left: in Games, and under Games in a search. Search and, in a category, the filter are round buttons at the end of the first line; the search opens as a bar in the middle. A game's page: logo, facts and story, its recomps as cards, pictures, the ways to Extensions and Mods. A recomp's page: Install, its numbers, what it is, needs and what is new, every version, the readme | Open on the first category |
| Settings | Category list, then left rail, centre settings, right contextual help and search; panes scroll independently. Categories: Appearance, Picture, Compatibility (installed and available compatibility tools), Downloads, Streaming, Input, Hosting, Extensions (with the sources under them; a Manage row opens the Store), Game information (only beside this device's own host), About | The first category |
| Notifications | A column of cards on the left over a dimmed page, not a dialog; toggled with Select or the bell; "Needs you" pinned at the top with questions first, then events by day, newest first | The first item; on a question its safe answer |

**Pages.** Every page keeps the same gutter on both sides, 2% of the window and at least 24 px, with its title in the same place and no width cap; the footer hints stand on the same line. Settings, the Store and the game page still have their own insets.

**A game's logo is its name**. In the Library, on the Shelf and on the game page the logo shows at once, never the name first. While it is read its place stays empty, at the same height; the name shows only when the game has no logo or it can't be read. The host bakes the logo's contrast into one picture for every device; no app works it out itself. On the desktop the Shelf and the game page draw it at the same size, at most 120 px high and 600 px wide.

**Library layouts**. The Library uses the page's width: a gutter of 2% (at least 24 px), no width cap, and 3 to 7 covers a row by the room there is. Settings › Appearance › Library layout chooses Grid (default) or Shelf. Shelf is the TV Shelf: one scrolling page with the cover row under the header, then the selected game's page without its Back button, cover or card (logo, status, facts, buttons, sections, play record). There is no separate game page. On the controller the focused cover sits in the left slot and the page follows it once focus rests; A on a cover runs the main action, drawn armed while a cover has focus; Down goes to the buttons, Down again scrolls the row away; B or Up from the buttons returns to the cover. With the mouse, hover selects nothing; a click selects a cover and slides it into the slot, a click on the selected cover runs its main action; the wheel over the row moves it two covers a notch, elsewhere it scrolls the page; two pointer-only buttons at the row's ends page it.

## 4. Controller, keyboard and mouse

**Buttons**: A confirm; B back and close; Y game menu where a game is focused or open; X filters on library screens and, on a changed row of the desktop game panel, Reset; Start app menu; Select notifications (N on a keyboard, outside text fields); LB/RB sections; LT/RT settings sections. Y and X show hints only where they act.

**Movement**:
- Screens are made of groups (header, primary actions, tabs, content, grid, list). Directions move within a group first and cross to the next group at its edge, in layout order.
- Exactly one press per move; A activates on the first press.
- Browse grids contain only game tiles. Download progress on a tile is a visible, unfocusable badge.
- A newer version of the app is a card of its own on top of Downloads: the app's box where a game has its cover, a blue wash from its side to the middle, a still accent glow and one filled button. That glow is the one that does not mean focus. While the update runs the button gives way to a progress bar, and focus stays on the card.
- Game grids wrap: Right on a row's last tile goes to the next row's first, Left on a row's first to the previous row's last, in reading order, stopping at the first and last game. A panel or details beside the grid keep Right from the last column. No other grid wraps.
- Visible Back buttons are for mouse and touch; directional movement never lands on them.
- Each screen remembers its last focus and restores it on return. Content that loads later takes focus only if the player has not moved.
- One navigator for the whole app, Settings included.
- Focused items scroll into view only as far as needed.

**Dialogs:** open on the declared default (the primary action; the safe choice for destructive confirmations; the first item for menus and lists). B always closes. On a host's question closing is not an answer: it waits in Notifications. A dangerous answer never has focus first; one that another device may give reads "<answer> · On <host>" and takes no press. Answers that do not fit on one line go one under the other. Focus returns to the control that opened the dialog. Dialogs trap focus and block section shortcuts.

**Focus appearance:** the focused item grows without shifting layout. On the desktop a row, a control or an option takes the accent tint and stays flat, a tab or tool of the top bars takes a light plate, and a cover or a card is lifted with a soft light, a deep shadow and a sheen. The phone does the same, and a button filled with a colour (Play) stands in the soft light instead of taking the tint. Items inside an open list show focus as a solid fill instead. Rings are not used as the focus indicator; the remaining global outline ring is retired.

**Keyboard and mouse:** arrows, Enter, Escape and Tab mirror the controller; right-click opens the same menu as Y; mouse wheel scrolls; hover is a light tint and does not move controller focus until a click. In a dialog the first confirm after the mouse only shows its focus, whatever the pointer rests on; in a host's question and in every window with a dangerous answer each first press does, except Back.

**Back order:** a field choice, then the dialog, then the panel or tab (returning to Overview), then the originating shelf, then Library. Mouse Back, Escape and B follow the same order.

## 5. Settings

- MyGS decides what it can: a setting exists only when a person has a real choice. A value MyGS can pick is fixed in code and has no row.
- Settings holds defaults only. A per-game change lives in the game panel and shows that it differs from the default, with Reset.
- Each group with advanced items ends with **Advanced ›**, which opens a sub-page; B returns to that row. The TV and phone Settings do the same, and a row is Advanced in the play overlay exactly where it is in Settings. In the game panel, Advanced is a tab.
- Search finds every row, including advanced ones and emulator schemas, and lands focus on the row.
- Autosave: switches and choices save at once; text and sliders save after a short pause. Write failures are shown on the row; pending edits are saved before launch or exit; an explicit discard exists when a save cannot complete.
- Controls: switches for on/off; a stepper for choices of a few values; a list for longer choices; sliders expand inside their row with a smaller title and live value above the track, and collapse on Back or vertical movement; preset values snap with marked ticks. Never a slider for a large numeric range; use a number field.
- Each row is one line: label, value, optional state tag (Changed for this game, Default). No sentences.
- Unsupported options are absent; options unavailable on this device say so in the hint footer.

## 6. Status, progress, notifications and dialogs

| Kind | Presentation | Example |
| --- | --- | --- |
| Status | On the item it concerns | Downloading 45%, Syncing saves, Offline |
| Progress | Inside the control that started it | The Play button shows a spinner, with a step bar and the stage on one line under it |
| Event | Banner, then the Notifications list, one action plus Dismiss | Download finished |
| Needs you | Banner, then pinned in the list until resolved; badge on the button | Pairing request, Cloud conflict found in the background |
| Blocking | A dialog, only when the current action cannot continue | Launch failed with recovery choices |

- The Notifications list is a column of cards on the left (400 px, 12 px inset, below the title bar). The page behind is frosted and dimmed on the desktop; the column itself has no surface. Each notification is its own solid card: the page behind never shows through. A click outside, B, Select or the bell closes it and focus returns to the opener. A card shows a picture (the game's cover when the notification is about a game, else an icon for what it opens: a download, a device, a warning or an error), a line with the game or kind and then the time, the title, up to two lines of detail, its action under the text (accent colour, at least 36 px high) and Dismiss as an X in the card's top right corner. The scrollbar is on the left, at the window's edge. Neighbours about the same game, or of the same kind, stack into one card with a count and one line each. "Needs you" cards are outlined in the accent colour and have no Dismiss. A question's card has the same buttons as its toast. The kind comes from what the notification opens, never from its wording. Controller: Up and Down move between notifications, Left and Right between a notification and its buttons.
- A question shows as a banner with its answers as buttons, at most two, the safe one first and filled, or with Open alone. Its X only puts it away: leaving, X and B are never an answer. The newest question's banner shows the Select glyph while a pad is used and an N key while a keyboard is, nothing for the mouse; both open Notifications on that question, with its safe answer focused.
- A request to join shows as a banner with Open, which opens its numbers over the page that shows.
- Banners queue at the top left; a new one enters at the top and pushes older ones down; each times out back into the Notifications button. Banners never take focus. A click on a banner does its action (the Notifications list when it has none); it also shows the action and Dismiss for the mouse. No banners during play.
- Timing: events stay 6 s, needs-you items 10 s; at most 3 banners show and the rest wait in the queue. With reduced motion, banners fade in place.
- Repeats merge into one entry with a count. Icon and colour match the kind and severity; success never uses an error colour and errors never use a success icon.
- A normal launch shows no banners.
- While the desktop app is closed, the tray shows the same notifications as desktop notifications, except during play.

**Windows (dialogs) and buttons**, the same in every app:

1. Every window has an X at the same place, top right (top left in Arabic). It does what B does, and focus skips it. In a window with steps the X closes the whole window, while B and Back go one step back; when something was typed or changed, the X first asks "Discard changes?", with Cancel filled and focused and Discard red. So does a window whose typed text is long: an address, the keys of a source. A single short value (a new name, one field of the game panel, the name of a copy) goes without a question. It stays in place while a long window scrolls, and the title keeps clear of it. Where Up and Down find no further control, they scroll the window's text. The TV has none. On a request to pair the X, B and a click outside only put it away, also while the new group gets its name: no group is made yet, and the request waits on this device. The desktop's command palette is a search box and not a window: no title and no X, and a click outside closes it. Side sheets are not windows: on the phone they have no X.
2. A click or tap outside does what B does, except while something runs and when typed or changed values would be lost (sign-in, Add game, Edit, a pairing under way). In a window with steps it does what the X does, never a step back, and nothing when something was typed or changed.
3. The safe answer comes first. When something would be lost, it is filled and focused, and the dangerous one is red and second. Otherwise the action is filled and focused. Lost means that MyGS cannot get it back by itself: saves, mods, a layout, a pairing. A tool or files it can download again are not lost. One exception: when the action lets someone else's code run in a new way (a recomp whose release changed), Cancel is filled and focused and the action is plain, though nothing is lost. Examples: going back to an older version of an extension opens on a filled Cancel with a plain "Go back", as long as nobody knows whether it reads the newer data; removing an extension offers a way without loss and one with it in the same window, so Cancel is filled, Remove is plain and works at once, and "Remove with data" is red and asks once more, naming what goes (an emulator's data can hold saves); an action that appears late, as Export in Diagnostics, never takes the focus; where the fill is the focus (MyGS Launcher and the desktop) it stays grey until it is chosen. With three answers the order is safe, dangerous, action: Cancel, Discard in red, then Save filled and focused, since saving loses nothing. Further answers are plain and stand between Cancel and the dangerous one. Answers that do not fit on one line stand one under the other, as wide as the window, in the same order. What a dangerous answer costs is said in the window's text, before the answers. MyGS TV shows focus with its ring (13b). Beside a dangerous answer its safe one is focused but not filled. MyGS Launcher and the desktop have no ring, so in their windows the strong fill is the focus and moves with it: the focused button is blue, or red for the dangerous answer; every other button is grey, the dangerous one with red text. The phone does the same with a controller; with touch nothing is focused and the answer that focus would enter on is filled. With the mouse the desktop shows no focus: the answer that focus would enter on is filled then, and the pointer only lightens the others. An answer that can still come has its room from the start, empty and passed over by the pad, so no other one moves when it does. In the first 0.4 s after a window or a step took the place of another, came by itself or got a new answer from a reply, only the way out works: a click on any other answer does nothing, nor does one on what acts at once in its body (a menu row without an arrow, a button, a number to pick). The pad and Enter wait too when one window or step follows another. Rows and text boxes work at once. A window or menu that the person opened from the page takes the first click at once; there only what loses something or gives a consent waits (a red answer, the plain answers beside a filled Cancel, a menu's row that removes).
4. The safe answer is "Cancel", except "Later" for a waiting restart and "Not now" for a game that has ended. When the action itself is a cancel, the safe answer never says "Cancel": for a download "Keep downloading", filled and focused, then "Cancel download" in red; for other work "Keep going", then "Cancel move", "Cancel import" and so on. The word "job" never shows. A question from a host keeps its own words and order; the host puts the safe answer first. A window that only informs has one button, "Close".
5. With a pointer, hover is a light tint on buttons, rows and cards. Growth and glow mean focus only, so two things never look focused at once. Game covers keep their hover.
6. The game panel, Variants and other side sheets close on a click outside, by rule 2.
7. What was sent and is not answered yet shows as a small spinner and a word ("Signing in") at the start of the line of answers, so that it is seen in a small window too and nothing moves. The form stays filled in until the answer comes. A download the window goes on with (a store's support while signing in) has one line between the body and the answers: what loads, how much of how much, and a bar; never a time left. While it tries again or cannot go on the bar is empty and the line says why; the room of the line stays until the next step. An action that comes with a failure (Retry) takes neither the fill nor the focus.
8. All windows come and go in one way: what is behind (its dim; the desktop does not blur it) and the window leave together. With reduced motion both only fade.

## 7. States

| State | Standard |
| --- | --- |
| Loading | Keep the layout; show placeholders in place; keep focus on a defined control; never focus the page body. |
| Empty | One short line and the one useful action (for example Install a game, Find devices). A library without games offers Sign in; it shows placeholders, never "No games yet", while this device's host starts and while a first library sync runs. |
| Error | Say what failed in plain words, on the item; offer the single fix. Diagnostics are a secondary action. |
| Success | Quiet: the item's status changes; no banner unless it finished in the background. |
| Offline | The item is greyed with an Offline status; details stay usable; actions that need the connection are absent or explain why in the footer. |
| Recovery | In place, where the failure happened (the Play row, the download row), never a separate screen. |

## 8. Visual system

- **Brand:** use `assets/brand` unchanged. The name in the logo is drawn in MyGS Display Heavy; never type it or redraw it, use the logo files. Rounded, restrained surfaces; no neon or esports styling.
- **Colours** (`apps/desktop-native/src/tokens.rs`): background `#151A21`, surface `#1B222C`, raised `#242C38`, line `#303A48`, foreground `#F3F6FA`, muted `#A2ADBD`, accent `#4C8DFF`, accent soft `#223959`, danger `#F5A5A5`; status tokens `--ok`, `--warn`, `--info` (text and soft fills, never a raw hex), `--on-accent`, and `--qr-paper` and `--qr-ink` for pairing QR codes (always dark on light). There is one theme, Graphite, and no setting for it. Availability and focus never rely on colour alone.
- **Ground, panels and windows of the desktop**: every page lies on the launcher's ground at 75%, Settings at 60%, and a game's picture lies over it at 41% under two shades; the title bar is see-through and the footer has a veil. Panels, menus, windows and cards are solid `surface` without a shadow. A side panel, Variants and Notifications lie on the page, blurred once and dimmed by half; a game's own panel keeps its cover and title sharp. A window only dims what is behind it. Rows have no frame, and neither have cards, but for a chosen card and a taken seat. A focused cover grows 2%, and no page carries the MyGS mark. On a page rows are plain `surface`, on a panel or in a window they have no ground until the pointer (a weak tint) or focus (the tint) is on them, and a row that can only be read stays on `raised` there with a grey value. One part draws it (`ui::row::ground`). Text boxes, segments and open lists keep their `line` edge. Edges: a panel its words' colour at 12%, a window `line`, a notification that waits for an answer the accent.
- **Type:** by size, the same in every app. The files are in `assets/fonts/res/font/`.
  - 28 px and up: MyGS Display Heavy (900). The desktop uses Bold (700) for a title with letters the font does not have, such as Arabic.
  - 16 to 28 px, titles and buttons: MyGS Title (Bold 700, SemiBold 600).
  - Button labels under 16 px: MyGS Text (Bold 700, SemiBold 600).
  - All other text under 16 px, and all running text: Nunito Sans on the desktop and the system's font on Android, for now.
  - The Android apps use copies with the line height of Android's Roboto (`apps/android/ui-common/src/main/res/font/`).
  - The MyGS fonts cover the same signs as the Nunito Sans files. The system's font draws every other letter; a typeface for Arabic is not decided.
  - One fixed scale app-wide: 28 page title, 20 selected item title, 16 screen title, 14 row, 12 caption, 11 hint, as `--type-*` tokens. The phone app uses the same roles (20, 16, 14, 12, 11 and 44 dp rows). A test on each side refuses other sizes.
- **Spacing and shape:** a 4 px grid; rows at least 44 px tall; card radius 16 px (`--radius-card`), control radius 10 px (`--radius-control`), and `--radius-round` for pills. These are the desktop's numbers; the corners of art are 8% of its short side, controls and panels one value per app. On the TV, app and input tiles are a little rounder than game covers (11% of their short side), and device and controller cards take 12.

## 9. Motion

- Motion tells a story: an element that opens grows from where it was triggered and returns there when it closes (covers into game pages, banners from and into the Notifications button, the game panel from the side it slides in on).
- Peer pages slide in their navigation direction; depth changes keep a continuous visual path.
- A banner is the same card as its entry in the Notifications list. Both are solid.
- Durations come from three tokens only: micro 120 ms, peer 220 ms, drill 260 ms, with one easing curve (`cubic-bezier(0.22, 0.8, 0.24, 1)`). A fourth, glide 1000 ms (`--motion-glide`), is for job progress bars only: linear, one read interval, five of it on Library covers.
- A progress bar without a known value never shows a share: a piece of 30% of the track runs through it from the start side to the end at an even speed, 1300 ms a run, without a pause. With reduced motion eight even pieces stand still from end to end. While its job waits, is paused or failed, the track is empty. The first value fills it from 0.
- The TV is slower and softer: micro 160 ms, focus 220 ms (a lift coming in), peer 300 ms (a lift settling out), drill 340 ms (rows, Home's vertical moves, drill-ins), same curve (`Motion` in `apps/android/tv/.../TvTheme.kt`).
- Animation starts on input, not after a host round-trip; data that arrives later fills in place.
- Reduced motion (saved preference or system setting) removes transforms and keeps only short fades; nothing that carries information is lost.
- Focus changes never shift layout.

## 10. Sound

- Short exponential blip cues for navigate, confirm, back, page and error, loud enough over a fan at full app and system volume.
- One global sound switch and volume in Settings.
- Cues answer the controller only; the mouse and the keyboard are silent. On the phone a tap plays the cue too.

## 11. Words

- The streaming machine is the **host**, never "PC" or "computer".
- Buttons are verbs (Play, Install, Pair). States are plain words (Downloading, Paused while playing, Retrying).
- One term per concept: game panel, game menu, host, device, group, location, compatibility tool (not runner), progress (not save location), Notifications, Downloads.
- The trusted group is the **group** (default name Home); each machine in it is a **device** (for example Living room PC) and its name is the **device name**. Never show one where the other belongs, never prefill one from the other, and every Rename names its target: Rename group in the group header, Rename on this device's own page or Settings renames this device only. "Network" is only the Wi-Fi.
- No raw ids, paths, version slugs or engine names (environment, prefix, binding, core) outside Advanced and diagnostics.
- No em dashes in UI text.

## 12. Accessibility

- Text scales without breaking layouts; contrast meets WCAG AA for text on every surface.
- Every control has an accessible name; dialogs have a name; icon-only buttons have labels; emoji in pairing have spoken names.
- Nothing is conveyed by colour alone.
- Reduced motion is honoured (section 9).
- Every screen is fully usable with controller only, keyboard only and mouse only.

## 13. Phone and landscape devices

- Design to the measured height budget first (about 308 dp usable on a phone held sideways, about 120 dp with the keyboard open): immersive mode, two-column layouts, scrollable overflowing content, primary action beside its field or on the keyboard's action key.
- No nested scrolling regions.
- The phone app (`apps/android/phone/`, sizes in `Phone.kt`): a top bar about 34 dp with the tabs as icons, only the open one or the one under a pointer with its name (none while the search field is open), and the bell last, rows 44 dp; corners (panels and cards 10, controls 8, art 8% of its short side), type 20 (selected item), 16 (screen title), 14 (row), 12 (caption) and 11 (hint). Library covers scale to fit seven a row and two rows on screen. Sheets (Filter & sort, the game panel, Variants) open on the right over the screen. The in-game panel opens from the edge where its handle is placed. It has MyGS Launcher's look: the colour fields behind every page without a game's picture, a halo and a shadow under a selected cover or card, a flat tint on rows, the blurred page behind side sheets and Notifications, and a plain dim behind windows.
- The phone upright: a page's name (28) with its round tools on top, and the tabs in a floating bar 58 dp high, 12 dp over the bottom, corners 20; lists end above it. The system's bars show. Three covers side by side, 12 dp apart. A side panel is a page of its own over the whole screen with Back and its name; its tabs are a row of icons, the open one with its name. Over a game's page the game's picture lies behind it, blurred and dimmed, and rows let it through; elsewhere the colour fields. Questions stand in the middle. Back is for a finger: a controller's focus never lands on it.
- The in-game handle and panel background sit flush with the chosen edge, over the cutout. The panel contents and the on-screen controller stay clear of the cutout. The join screen has a top-left menu button.

## 13b. TV

- The TV follows this file with a 10-foot layout: 5% safe margins, every screen usable with the remote's arrows, centre and Back. Settings categories switch with LT and RT. The open Settings rail shows a controller hint above for the previous category and below for the next, when a category exists in that direction. The game panel and in-game overlay switch tabs with LB, RB, LT and RT. On the TV there is no hint footer. Focus on a cover, an app or a tile is a lift with a halo and a soft shadow; on a row, a menu option or a button it is a flat tint; never a ring.
- Shortcuts is grouped by place on the full-screen menu frost and fits on one screen at 1080p. It opens outside a stream on remote Menu or a 600 ms Select hold, and closes on Menu, B or Back. In the Launcher a 600 ms Menu hold opens Android's settings instead. Controller Start opens Settings on the top-level screens. The Settings category triggers and top-bar bumpers keep their space and show Kenney glyphs only while a controller is in use. Launcher Home shows a Shortcuts mark with remote Menu or held Select until the first open.
- Moving up into the tab bar lands on the active tab. A focus move draws two items and recomposes none.
- Outside frosted panels, the background blur is a tiny image drawn scaled up. There is no motion blur, and the focus ring is one stroke drawn in the draw phase.
- TV Settings categories: App, Picture, Streaming, Controller, Extensions, About. Controller rows live in Controller, not Streaming; Stream stats overlay sits beside Performance bar; there is no per-host stream panel.
- The TV has no camera and no keyboard: pairing asks for approval first; text uses the on-screen keyboard.
- The bell sits after Search among the bar's tools, with one dot in the colour of the most urgent unread item. Notifications are cards at the right edge over the frosted screen.
- Questions: a window is the pairing card's size and surface, centred, the title first and who asks last; only the focused answer is filled (section 6). A toast is 400 dp wide under the bell, edged in the accent, its answers grey because it never has focus. Two answers stand side by side; one that does not fit goes on to a second line.
- Back held for 600 ms opens Notifications only while a question's toast is up, and the toast says "Hold Back". Nowhere else does a held Back mean anything.
- Guide during play: a release within one second opens the play overlay; held for one second it goes to the game while still held. The remote's Back during a stream opens the overlay on its release.
- A remote is not a controller: its keys reach the game only with a real keyboard attached.
- The Library is a Shelf, one vertical page: the cover row with the focused cover in a fixed slot at its start, then the selected game's head, buttons and sections; there is no separate game page and no other layout. A on a cover runs the main action, Down reaches the buttons, Down again scrolls the row out, B or Up brings the cover back. Left on the first cover opens Search, Filter and Sort. After a game the Shelf selects it.
- Top bar: the tabs Library, Downloads, Controllers and Devices on the left; Search, Notifications, a round Settings icon (tinted while Settings is open), Wi-Fi and the clock with a short date on the right; no logo. Moving along the bar only highlights; A opens. LB and RB switch tabs.

## 13b-2. MyGS Launcher

- MyGS TV and MyGS Launcher are one app. The Launcher is that app as the TV's home screen, and 13b describes both. A change to a screen reaches both; the two differ only where `HOME_APP` says so, and a test names the files that may ask.
- Only in the Launcher: the rows Inputs and Apps, the Home button, Back staying on Home, other apps' notifications, the screensaver and Turn off after, Settings › Home and the entry for Android's own settings. Its first tab is named Home.
- Home: rows Inputs, Apps and Games over the backdrop, the focused row at the screen's middle, the others dimmed. Inputs tiles 150 x 85 dp, app banners 176 x 99 dp, the focused app's name under its row. Down from Apps hands the screen to the Shelf with drill timing; Up from the Shelf's covers plays it back.
- Settings starts with Home, under the entry for Android's own settings.
- First open (both TV apps, new installs only): no top bar, the logo at the top left, one centred page at a time on Home's ground: a welcome with the large logo that names the app, Connect to your games, the number, then in the Launcher Set up this TV with its real settings. Connect shows the devices nearby and the code to download MyGS side by side from the start; that card alone says PC. Skip is there at once in the Launcher, which calls connecting recommended, and after 5 seconds in MyGS TV, whatever was found, with what is missing without a device. Nothing moves and focus stays where it is when a device or Skip appears. Back goes one page back; on the settings it does what Done does.
- A nearby device that was asked shows a small spinner and Asking in place of Pair or Ask to join until it answers or its number shows.
- The Games row's title sits over its covers as the other rows' titles do and hides while Games has focus.

## 13c. Play overlay (TV and phone)

This is the one exception to principle 3.

- The play overlay is one place for most choices during play. It may repeat rows that live in Settings, and uses the same row: a change there is the Settings value (on the phone, the playing game's own value). Every overlay row with a saved value can also be set for one game from the game page's More on the desktop, the TV and the phone, kept on the host.
- No game title on top. No headings for when a change applies (no "Applies now", "Restart" or similar sections). Each tab is one flat list.
- Vertical icon rail outside the focus order, switched with LB, RB, LT and RT: Picture, Stream, Sound, Controls, Info, with Leave at the bottom. The phone keeps Controls first. The overlay never reopens on Leave.
- A tab with advanced rows ends with **Advanced**, which opens a page inside the sheet; B returns to that row.
- Status is on the row: "Applying" while the host takes a live change, its failure, or "After restart" for a value the running game does not use yet.
- Closing with a restart value pending shows one prompt: "Restart game to apply?", the changed row names on one line, "Unsaved progress may be lost.", buttons Restart and Later. Focus opens on Later; B is Later. After Later the prompt stays away until another restart value changes.
- Leave holds Restart game above Close game. A device that only watches gets no row, button or prompt that could restart or close the game.

# ScrollShot

[English](#english) | [Polski](#polski)

---

<a name="english"></a>
## English

**ScrollShot** is a Windows desktop utility written in Rust (`eframe` / `egui`) for capturing **vertical and horizontal scrolling screenshots** of windows, custom screen regions, and scrollable webpage containers, then automatically stitching them into a single PNG image.

<img width="1030" height="929" alt="shotscrollEN" src="https://github.com/user-attachments/assets/54140ce0-78e8-4f00-8402-bc64110d76ba" />

> **Note:** Always compare the final stitched screenshot with the original source. Automated image stitching may occasionally drop or duplicate a line of text or part of an image, especially with smooth scrolling, animations, or sparse/repetitive backgrounds.

### Features

- **Three capture modes:**
  - **Window list:** Pick any open application window.
  - **Mouse area selection:** Interactive full-screen overlay with a **4× magnifying loupe**, crosshair, and live pixel coordinates/dimensions (`x,y | WxH px`).
  - **Web Element Picker (Tampermonkey bridge):** Select and scroll an inner scrollable container inside a webpage (e.g., AI chats, wide tables, sidebars) via a local HTTP bridge on `127.0.0.1:47821` paired with `scrollshot_web.user.js`.
- **Vertical & Horizontal scrolling** (`Pionowo` / `Poziomo`).
- **15 scroll strategies (`0`–`14`):**
  - `0.` Program default (adaptive: Win32 scrollbars → wheel outside/over target → `PostMessageW` wheel)
  - `1.` Mouse wheel
  - `2.` Held LMB + mouse move (drag scrolling)
  - `3.` Right–Left arrows
  - `4.` Up–Down arrows
  - `5.` `PageUp`–`PageDown` keys
  - `6.` `Shift + Space`
  - `7.` `Space`
  - `8.` `Shift + Mouse wheel`
  - `9.` `Alt + Right–Left arrows`
  - `10.` `Alt + Up–Down arrows`
  - `11.` `Ctrl + Right–Left arrows`
  - `12.` `Ctrl + Up–Down arrows`
  - `13.` Custom keys (user-recorded forward and backward key/modifier combos)
  - `14.` **When `scroll=zoom` in program** — locates the scrollbar (via Windows UI Automation, Win32 `GetScrollBarInfo` / `EnumChildWindows`, and edge pixel scanning), positions the cursor on the scrollbar edge (extreme left edge for vertical, bottom edge for horizontal) to scroll with the mouse wheel without triggering canvas zoom, with Win32/UIA/keyboard fallbacks and dedicated zoom-mode stitching.
- **Anti-interference & anti-tooltip protection:**
  - Locks physical mouse movement, clicks, and wheel input via a low-level hook (`WH_MOUSE_LL`) and `ClipCursor` during capture.
  - Temporarily increases `SPI_SETMOUSEHOVERTIME` and dismisses visible Win32/taskbar/Qt tooltips before every frame capture so hover popups are not baked into the screenshot.
- **Global hotkeys:**
  - Customizable global **START** shortcut (default: `Ctrl+F12`).
  - Global **`ESC`** cancellation anytime — stops scrolling safely and stitches everything captured so far.
- **Diagnostics & slice export:**
  - **DIAGNOSIS (`DIAGNOZA`):** Writes `<name>_NN_diag.txt` with screen resolution, output size, slice dimensions, and stitching shift logs.
  - **SLICES (`KAWAŁKI`):** Keeps raw `<name>_NN_slice_K.png` frames instead of cleaning them up.
- **Bilingual UI & themes:** Instant **PL / EN** language switch and **Dark / Light** theme toggle; saves window position in `scrollshot_pos.txt`.

### Requirements

- **OS:** Windows 10 / 11
- **Toolchain:** [Rust](https://www.rust-lang.org/tools/install) (MSVC toolchain)
- **Optional (for Web Element Picker):** [Tampermonkey](https://www.tampermonkey.net/) browser extension with Developer Mode / User Scripts enabled and `scrollshot_web.user.js` installed (allow local connections to `127.0.0.1`).

### Building & Running

```bash
git clone <your-repo-url>
cd scrollshot
cargo build --release
```

Run directly with:

```bash
cargo run --release
```

The compiled binary will be located at `target/release/scrollshot.exe`.

### Usage

1. Launch **ScrollShot**.
2. Choose a target:
   - select a window from the list,
   - click **Select area with mouse...** and drag a rectangle around the scrolling content (excluding toolbars, status bars, and scrollbars), or
   - click **Pick Web Element...** to highlight and click a scrollable container in your browser.
3. Choose **Vertical** or **Horizontal** scroll direction.
4. Leave scroll mode on `0` (default) or pick a specific mode (`1`–`14`) if needed.
5. Adjust **Max slices** (`2`–`500`, default `160`) and **Delay [ms]** (`150`–`2000`, default `400`).
6. Click **Start - scroll and stitch** or press your global **START** hotkey (default `Ctrl+F12`). Press **`ESC`** anytime to stop early and stitch partial results.
7. Output PNG files are saved automatically in the current working directory as `<sanitized_name>_01.png`, `_02.png`, etc.

### Troubleshooting Tips

- Set the captured page/app zoom to **100%** if stitching fails.
- Instead of capturing a whole window, **select only the scrolling content** with an appropriate width and **exclude scrollbars, headers, floating buttons, and status bars**.
- Increase **Delay [ms]** (e.g. `600`–`1000 ms`) for apps using smooth animated scrolling or lazy-loading images.
- Use **Pick Web Element...** for web pages with inner scrollable panels (AI chats, wide tables, sidebars).
- For CAD, maps, diagrams, or image viewers where the mouse wheel zooms instead of scrolling, use mode **`14. When scroll=zoom in program`**.
- Enable **DIAGNOSIS** + **SLICES** to inspect `*_diag.txt` and individual `*_slice_*.png` images when debugging difficult targets.

### Dependencies

- [`eframe`](https://crates.io/crates/eframe) `0.27` — GUI (`egui`)
- [`image`](https://crates.io/crates/image) `0.25` — image processing and PNG export
- [`xcap`](https://crates.io/crates/xcap) `0.5` — screen and monitor capture
- [`enigo`](https://crates.io/crates/enigo) `0.4` — simulated keyboard and mouse input
- [`anyhow`](https://crates.io/crates/anyhow) `1.0` — error handling
- [`windows`](https://crates.io/crates/windows) `0.58` — Win32 APIs, UI Automation, DPI awareness, and low-level mouse hooks

---

<a name="polski"></a>
## Polski

**ScrollShot** to aplikacja desktopowa dla systemu Windows napisana w języku Rust (`eframe` / `egui`), służąca do wykonywania **przewijanych zrzutów ekranu (pionowych i poziomych)** dla całych okien, zaznaczonych obszarów ekranu oraz wybranych elementów stron WWW, a następnie automatycznego sklejania ich w jeden plik PNG.

<img width="1038" height="936" alt="shotscrollPL" src="https://github.com/user-attachments/assets/efbe4cd8-5113-42ac-8a8f-4e916e533faa" />

> **Uwaga:** Po wykonaniu przewijanego zrzutu zawsze porównaj wynik z oryginałem. Program przy automatycznym sklejaniu może sporadycznie usunąć lub powielić fragment tekstu albo obrazu (nawet 1 wiersz), szczególnie przy płynnym przewijaniu, animacjach lub bardzo jednolitym tle.

### Funkcje

- **Trzy tryby wyboru celu:**
  - **Lista okien:** wybór dowolnego otwartego okna programu.
  - **Zaznaczanie obszaru myszką:** pełnoekranowa nakładka z **lupą 4×**, celownikiem i podglądem współrzędnych oraz rozmiaru w pikselach (`x,y | WxH px`).
  - **Wybór elementu WWW (Tampermonkey):** wskazywanie i przewijanie konkretnego kontenera wewnątrz strony (np. okna czatów AI, szerokie tabele, panele boczne) przez lokalny mostek HTTP na `127.0.0.1:47821` ze skryptem `scrollshot_web.user.js`.
- **Przewijanie pionowe i poziome** (`Pionowo` / `Poziomo`).
- **15 trybów przewijania (`0`–`14`):**
  - `0.` Domyślny w programie (adaptacyjny: natywne paski Win32 → kółko myszy → `PostMessageW`)
  - `1.` Scroll myszy (programy Windows)
  - `2.` Wciśnięty LPM + ruch myszką (przeciąganie)
  - `3.` Strzałki prawo-lewo
  - `4.` Strzałki góra-dół
  - `5.` Klawisze `PageUp`–`PageDown`
  - `6.` `Shift + Spacja`
  - `7.` `Spacja`
  - `8.` `Shift + scroll myszy`
  - `9.` `Alt + strzałki prawo-lewo`
  - `10.` `Alt + strzałki góra-dół`
  - `11.` `Ctrl + strzałki prawo-lewo`
  - `12.` `Ctrl + strzałki góra-dół`
  - `13.` Inne klawisze (własne kombinacje do przewijania w przód i w tył)
  - `14.` **Gdy w programie `scroll=zoom`** — wyszukuje pasek przewijania (przez Windows UI Automation, Win32 `GetScrollBarInfo` / `EnumChildWindows` i skanowanie krawędzi), ustawia kursor na jego krawędzi (skrajna lewa krawędź dla pionu, dolna krawędź dla poziomu) i przewija scrollem myszy bez wywoływania zoomu, z zapasowymi metodami Win32/UIA/klawiszowymi oraz osobnym algorytmem sklejania dla trybu zoom.
- **Ochrona przed przypadkowymi akcjami i tooltipami:**
  - Blokuje ruch, kliknięcia i kółko fizycznej myszy na czas zrzutu (hook `WH_MOUSE_LL` + `ClipCursor`).
  - Tymczasowo wydłuża `SPI_SETMOUSEHOVERTIME` oraz ukrywa widoczne tooltipy i miniatury paska zadań przed każdą klatką, aby dymki nie wklejały się w zrzut.
- **Globalne skróty:**
  - Konfigurowalny globalny skrót **START** (domyślnie `Ctrl+F12`).
  - Globalny klawisz **`ESC`** — bezpiecznie przerywa zrzut w dowolnym momencie i skleja zebrane dotąd wycinki.
- **Diagnostyka i zapis kawałków:**
  - **DIAGNOZA:** zapisuje plik `<nazwa>_NN_diag.txt` z rozdzielczością ekranu, rozmiarem wyniku, wymiarami części i logiem sklejania.
  - **KAWAŁKI:** zachowuje surowe wycinki `<nazwa>_NN_slice_K.png`.
- **Interfejs PL / EN i motywy:** przełącznik języka **PL / EN** oraz motywu **Ciemny / Jasny**, zapamiętywanie pozycji okna w `scrollshot_pos.txt`.

### Wymagania

- **System:** Windows 10 / 11
- **Narzędzia:** [Rust](https://www.rust-lang.org/tools/install) (toolchain MSVC)
- **Opcjonalnie (do trybu „Wybierz element WWW...”):** rozszerzenie [Tampermonkey](https://www.tampermonkey.net/) w przeglądarce z włączonym trybem dewelopera / zezwoleniem na skrypty użytkownika oraz dodanym skryptem `scrollshot_web.user.js` (zezwól na połączenia z `127.0.0.1`).

### Kompilacja i uruchomienie

```bash
git clone <adres-repozytorium>
cd scrollshot
cargo build --release
```

Szybkie uruchomienie:

```bash
cargo run --release
```

Gotowy plik wykonywalny powstanie w `target/release/scrollshot.exe`.

### Jak używać

1. Uruchom **ScrollShot**.
2. Wybierz cel zrzutu:
   - wskaż okno z listy,
   - kliknij **Zaznacz obszar myszką...** i obrysuj wyłącznie przewijaną treść (omijając paski narzędzi, menu i suwaki), albo
   - kliknij **Wybierz element WWW...**, najedź na przewijany element w przeglądarce i kliknij go.
3. Wybierz kierunek przewijania: **Pionowo** lub **Poziomo**.
4. Pozostaw tryb `0` (domyślny) lub wybierz konkretny tryb (`1`–`14`).
5. W razie potrzeby dostosuj **Max wycinków** (`2`–`500`, domyślnie `160`) oraz **Opóźnienie [ms]** (`150`–`2000`, domyślnie `400`).
6. Kliknij **Start - przewiń i sklej** lub naciśnij skrót **START** (domyślnie `Ctrl+F12`). Klawisz **`ESC`** przerywa pracę w dowolnym momencie i zapisuje wynik częściowy.
7. Gotowe obrazy zapisują się automatycznie w bieżącym katalogu roboczym jako `<nazwa>_01.png`, `_02.png` itd.

### Wskazówki przy problemach

- Zmniejsz powiększenie (zoom) przechwytywanej strony do **100%**.
- Zamiast całego okna zaznacz samą przewijaną treść o odpowiedniej szerokości — **nie zaznaczaj suwaków przewijania, górnych pasków menu ani pływających przycisków**.
- Zwiększ **Opóźnienie [ms]** (np. `600`–`1000 ms`), gdy aplikacja używa płynnego animowanego przewijania (smooth scroll) lub wolno doczytuje obrazy.
- Na stronach z wewnętrznymi panelami przewijanymi używaj trybu **Wybierz element WWW...**.
- W programach CAD, mapach, schematach i przeglądarkach grafiki, gdzie kółko myszy przybliża zamiast przewijać, użyj trybu **`14. Gdy w programie scroll=zoom`**.
- Włącz **DIAGNOZA** i **KAWAŁKI**, aby przejrzeć plik `*_diag.txt` oraz poszczególne wycinki `*_slice_*.png`.

### Zależności

- [`eframe`](https://crates.io/crates/eframe) `0.27` — interfejs graficzny (`egui`)
- [`image`](https://crates.io/crates/image) `0.25` — przetwarzanie obrazu i zapis PNG
- [`xcap`](https://crates.io/crates/xcap) `0.5` — przechwytywanie ekranu i okien
- [`enigo`](https://crates.io/crates/enigo) `0.4` — emulacja klawiatury i myszy
- [`anyhow`](https://crates.io/crates/anyhow) `1.0` — obsługa błędów
- [`windows`](https://crates.io/crates/windows) `0.58` — Win32 API, UI Automation, obsługa DPI oraz niskopoziomowe hooki myszy

- 

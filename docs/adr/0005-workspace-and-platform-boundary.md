# ADR 0005: workspace, платформенная граница и изоляция unsafe

## Контекст

До фазы 0 проект был одним бинарным крейтом: доменная логика, egui-интерфейс,
Win32/COM-реализации и `unsafe` находились в одних и тех же модулях (`src/`).
Из-за этого:

- нельзя было собрать переносимую часть под другую ОС, не компилируя Win32;
- `unsafe` был рассыпан по всему бинарнику и не отделялся компилятором от
  безопасного кода;
- общие модули и платформенные обёртки нельзя было версионировать и
  проверять независимо;
- для каждой ОС пришлось бы тащить в один бинарник все платформенные
  зависимости сразу.

Цель фазы 0 — разделить код по типам модулей: **кроссплатформенные крейты
не меняются от ОС к ОС**, а **ОС-специфичные крейты переписываются/добавляются
для новой ОС отдельно**. Универсальный бинарник «всё в одном» не делаем:
он тяжелее и смешивает платформенные зависимости.

## Решение

### 1. Workspace из независимых крейтов

Зависимости направлены только «внутрь»:

```text
crates/
  cdo-core/             домен, конфиг, геометрия, хоткеи, правила процессов,
                        GIF/изображения, иконка, frame cap; без egui и ОС
  cdo-platform/         безопасные трейты, DTO, fake-реализация; без ОС и unsafe
  cdo-platform-windows/ Win32/COM-реализация cdo-platform; единственное место с unsafe
  cdo-ui/               egui-представления, состояние настроек, preview-cache;
                        зависит только от cdo-core/cdo-platform, без ОС и unsafe
  cdo-app/              оркестрация сервисов, event loop, запуск/fallback
                        рендера, логирование и crash hook; без ОС и unsafe
  cdo/                  тонкий composition root: выбирает платформенный крейт по ОС
  cdo-bench/            отдельный benchmark-only бинарник (исключение из правил)
```

Стрелки зависимостей:

```text
cdo-core <- cdo-platform <- cdo-platform-windows
cdo-core <- cdo-ui
cdo-core + cdo-platform + cdo-ui <- cdo-app <- cdo
```

- `cdo-core`, `cdo-platform`, `cdo-ui`, `cdo-app` и `cdo` не содержат
  `#[cfg(windows)]`-веток бизнес-логики и не знают про Win32/COM.
- `cdo-platform-windows` реализует безопасные трейты `cdo-platform`;
  `#[cfg(windows)]`/`windows`/`windows-sys`/`rfd` находятся только здесь
  (и в composition root для выбора платформенного крейта).
- `cdo-ui` работает только через `PlatformHandle`/трейты `cdo-platform`,
  поэтому для новой ОС достаточно добавить `cdo-platform-<os>` с той же
  безопасной реализацией и подключить его в `crates/cdo/Cargo.toml` под
  `[target.'cfg(target_os = "...")'.dependencies]`. Общие крейты при этом не
  форкаются и не переписываются.
- Ветки кода по ОС — это крейты и target-зависимости Cargo, а не отдельные
  git-ветки: общий код остаётся одним, а платформенный бинарник линкует только
  свою ОС-реализацию.

### 2. Политика unsafe

- `#![forbid(unsafe_code)]` в `cdo-core`, `cdo-platform`, `cdo-ui`, `cdo-app`
  и `cdo`.
- В `cdo-platform-windows`: `#![deny(unsafe_code)]` на уровне крейта,
  `#![allow(unsafe_code)]` точечно только в модулях-обёртках Win32/COM
  (`monitors`, `hotkey_service`, `tray_service`, `process_service`,
  `single_instance`, `overlay`, `system`) и `#![deny(unsafe_op_in_unsafe_fn)]`.
- Публичный API платформенного крейта — только безопасные типы, `Result`,
  RAII-ручки и трейты; сырые `HWND`/`HANDLE`/`HMONITOR` не выходят наружу.
- `cdo-bench` — документированное исключение (отдельный бинарник, не входит в
  основной продукт); `unsafe` в нём оформляется по тем же правилам (одиночные
  операции + `// SAFETY:`), метрики и синтетические хоткеи изолированы в
  `crates/cdo-bench/src/metrics.rs`, а единственный GL-запрос имени рендера —
  в `crates/cdo-bench/src/main.rs`.

Линты `clippy::undocumented_unsafe_blocks` и
`clippy::multiple_unsafe_ops_per_block` включены в `cdo-platform-windows` и
`cdo-bench`: каждый `unsafe`-блок содержит одну операцию и
`// SAFETY:`-комментарий с инвариантами.

### 3. Сборка под разные ОС

- Никакого универсального бинарника: каждая ОС компилирует свой composition
  root-бинарник, зависящий только от своего платформенного крейта.
- Флаги компилятора, специфичные для ОС/таргета, задаются точечно в
  `.cargo/config.toml` в таблицах `[target.<triple>]` (сейчас там Windows
  MSVC `+crt-static`); общие opt-level/LTO-профили — в корневом `Cargo.toml`.
- `build.rs` с Windows-ресурсом иконки живёт в `crates/cdo` и срабатывает
  только для `CARGO_CFG_TARGET_OS == "windows"`; на других ОС он ничего не
  делает.
- Будущие платформенные крейты (`cdo-platform-macos`, `cdo-platform-linux`)
  подключаются target-таблицами и не требуют правок `cdo-core`/`cdo-ui`.

### 4. Текущее состояние фазы 0

Фаза 0 завершена:

- workspace и перенос модулей по крейтам; `cdo-platform` с безопасными
  трейтами/DTO и `FakePlatform`; `cdo-platform-windows` как единственный
  крейт с Win32 и `unsafe`; `cdo-core` без egui/ОС/unsafe; `cdo-ui`,
  `cdo-app` и `cdo` без ОС/unsafe; `cdo` — тонкий бинарник с
  target-зависимостью и прежним именем `custom-desktop-overlay`;
  `cdo-bench` переведён на workspace-крейты;
- `ui.rs` разбит на `crates/cdo-ui/src/ui/` и тематические модули
  (`profiles`, `profile_settings`, `hotkeys_tab`, `general`, `process`,
  `widgets`, `util`, `tests`);
- оркестрация и платформенные сервисы (трей, хоткеи, overlay, watcher'ы,
  single instance, диалоги, видимость окна, `eframe::App`) вынесены в
  `cdo-app::App` (`crates/cdo-app/src/app.rs`); `cdo_ui::SettingsUi`
  отвечает только за состояние представления и выставляет запросы
  (`take_*`, `overlay_request`, `apply_foreground_process` и т.п.);
- стабильные `ProfileId(u64)` и `MonitorId(String)` в `cdo-core::ids`;
  конфиг, правила переключения, `MonitorInfo`, активный/выбранный/fallback
  профили UI хранят ID, а не индексы; перестановка профилей больше не требует
  ручного ремапа индексов;
- `thiserror`-ошибки в библиотечных крейтах (`config::ConfigError`,
  `media::MediaError`, `CaptureShortcutError`, `AppInitError`);
- логирование через `tracing`/`tracing-subscriber` в stderr; уровень
  задаётся `CDO_LOG` (по умолчанию `debug` в debug-сборке и `info` в
  release); panic hook пишет `crash.log` рядом с exe
  (`crates/cdo-app/src/crash.rs`);
- `#![warn(missing_docs)]` во всех библиотечных крейтах, публичные API
  документированы;
- включены `clippy::undocumented_unsafe_blocks` и
  `clippy::multiple_unsafe_ops_per_block` (в `cdo-platform-windows` и
  `cdo-bench`), все `unsafe`-блоки раздроблены на одну операцию с
  `// SAFETY:`-комментариями;
- CI (`.github/workflows/ci.yml`): Windows (`fmt`, `clippy -D warnings`,
  тесты, сборка), Linux-check переносимых крейтов и job безопасности с
  `cargo deny check` (`deny.toml`: advisories, лицензии, дубликаты,
  источники) и `cargo audit`;
- после ревью фазы 0: `StubPlatform` в `cdo-platform` для production-сборок
  без ОС-бэкенда (сервисы честно возвращают `None`, окно настроек не
  скрывается); `cdo-platform-windows` больше не зависит от `eframe` — только
  от `glow` для чтения строки GL_RENDERER; GIF-лимиты проверяются потоково,
  без предварительной сборки всех кадров; ошибки/паника на границах
  Win32-колбэков и старте сервисов обрабатываются без утечек.

## Последствия

- Платформенный код отделён компилятором: случайный `unsafe` или Win32 в
  общем коде не соберётся.
- Добавление новой ОС = новый `cdo-platform-<os>` + target-строка в
  composition root; общие крейты не меняются.
- Бинарник каждой ОС содержит только нужный платформенный backend.
- Появляется больше крейтов и явных границ; публичные API нужно поддерживать
  в актуальном состоянии.
- `cdo-ui` и `cdo-app` разделены по ответственности: `SettingsUi` владеет
  состоянием представления, `App` — сервисами, event loop и обработкой
  запросов; новые сервисы добавляются в `cdo-app` через трейты
  `cdo-platform`.

## Условия пересмотра

- Появится ОС, для которой безопасных трейтов `cdo-platform` недостаточно
  (потребуются новые DTO/абстракции).
- Понадобится общий бинарник для нескольких ОС (например, macOS universal
  binary): тогда composition root сможет выбирать backend во время выполнения,
  но платформенные крейты останутся раздельными.
- Аудит покажет, что какие-то платформенные обёртки стоит вынести в отдельный
  процесс/крейт по соображениям безопасности.

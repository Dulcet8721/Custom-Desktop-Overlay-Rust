# Подготовка среды

Проверено на машине: Windows 11 build 26200, 161 ГБ свободно, Git 2.55,
`winget` 1.30.

Установлено:

- Rust 1.100.1, stable, host `x86_64-pc-windows-msvc`;
- Visual Studio Build Tools 2022;
- Windows SDK 10.0.26100;
- проверка `rustc hello.rs` + `link.exe` прошла: `link ok`.

## 100% нужно

| Что | Зачем | Как поставить |
|---|---|---|
| Rustup + stable MSVC toolchain | Компилятор `rustc`, `cargo`, стандартная библиотека | `winget install --id Rustlang.Rustup -e` |
| Visual Studio 2022 Build Tools | MSVC `cl.exe`/`link.exe` и Windows SDK: заголовки и библиотеки `user32`, `d3d11`, `d2d1`, `dcomp`, `dwrite`, `shell32` | см. команду ниже |
| Windows SDK | Win32/D3D11/D2D/DComp/DirectWrite | входит в workload VCTools; при необходимости отдельно |
| Git | Версионирование | уже установлен |
| Редактор с rust-analyzer | Навигация, автодополнение, ошибки | VS Code + расширение или RustRover |

Установка Rust:

```powershell
winget install --id Rustlang.Rustup -e --accept-package-agreements --accept-source-agreements
```

После установки открыть новый терминал и выполнить:

```powershell
rustup default stable-x86_64-pc-windows-msvc
rustup component add rustfmt clippy
rustup show
```

Установка Build Tools с C++ workload (простой, но более тяжёлый вариант):

```powershell
winget install --id Microsoft.VisualStudio.2022.BuildTools -e --accept-package-agreements --accept-source-agreements --override "--wait --passive --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
```

Для Rust достаточно меньшего набора. Экономный вариант — только MSVC x64/x86 и Windows SDK:

```powershell
winget install --id Microsoft.VisualStudio.2022.BuildTools -e --accept-package-agreements --accept-source-agreements --override "--wait --passive --norestart --add Microsoft.VisualStudio.Component.VC.Tools.x86.x64 --add Microsoft.VisualStudio.Component.Windows11SDK.26100"
```

Проверка, что MSVC и SDK встали:

```powershell
& "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
```

Если Windows SDK не установился вместе с workload:

```powershell
winget install --id Microsoft.WindowsSDK.10.0.26100 -e --accept-package-agreements --accept-source-agreements
```

## Сколько места нужно

Оценки для x64 Windows, stable MSVC, без полной Visual Studio IDE.

### Минимум: hello world

| Компонент | Скачать | На диске |
|---|---:|---:|
| `rustup-init.exe` | ~13 МБ | ~50 МБ |
| Rust toolchain: rustc, std, cargo, docs, rustfmt, clippy | ~150 МБ | ~0,7–1,1 ГБ |
| MSVC Build Tools: только `VC.Tools.x86.x64` + Windows SDK | ~1,5–2,5 ГБ | ~4–6 ГБ |
| Кэш установщика Visual Studio (временно) | — | ~1–2 ГБ |
| `target/` hello world | — | <50 МБ |
| **Итого** | **~1,7–2,7 ГБ** | **~5–7 ГБ после очистки кэша** |

Во время установки лучше иметь **10 ГБ** свободными. Если ставить
workload `VCTools` с `--includeRecommended`, цифры вырастают примерно до
**3–4 ГБ скачать / 7–9 ГБ на диске**, плюс кэш. Для Rust это не обязательно:
достаточно Individual Components → MSVC v143 x64/x86 + Windows 11 SDK.

### Полный старт переноса: egui + windows + image + tray/hotkeys

| Компонент | Скачать | На диске |
|---|---:|---:|
| Всё из hello world | ~1,7–2,7 ГБ | ~5–7 ГБ |
| Cargo registry: исходники зависимостей | ~100–300 МБ | ~0,5–1,5 ГБ |
| `target/debug` первого GUI-билда | — | ~3–6 ГБ |
| `target/release` | — | ~1–2 ГБ |
| **Итого** | **~2–3,5 ГБ** | **~10–16 ГБ** |
| С запасом на wgpu, тесты, несколько профилей сборки | — | **~15–20 ГБ** |

`target/` — не «установка», его можно удалить через `cargo clean` и собрать
заново. Постоянный след после очистки: Rust + Build Tools + SDK + registry,
примерно **6–9 ГБ**. Кэш Visual Studio Installer чистится в самом установщике
(«Delete downloaded files»); это освобождает ещё 1–3 ГБ.

На этой машине свободно 161 ГБ, так что даже 25 ГБ под всё — не проблема.
Разумный резерв на старт: **20–25 ГБ**, чтобы не думать о месте, пока
`target/` и кэши растут.

## Проверка среды

```powershell
rustc -vV
cargo --version
rustup show
cargo run -p cdo --bin custom-desktop-overlay
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo fmt --check
```

`cargo run -p cdo --bin custom-desktop-overlay` в этой папке должен запустить окно настроек.

Дополнительно стоит проверить:

1. Минимальное Win32-приложение с `windows` crate: например, `MessageBoxW` или `GetSystemMetrics`.
2. Окно `eframe`/`egui`: запускается, реагирует на мышь, закрывается.
3. Создание D3D11-устройства: hardware, вывод имени адаптера и feature level.
4. Прозрачное окно с DirectComposition: статичный PNG, click-through, topmost.
5. Сборка release со static CRT: запускается на машине без Visual C++ Redistributable.

## Настройки проекта

`rust-toolchain.toml` фиксирует stable и компоненты. `.cargo/config.toml`
включает статический CRT для MSVC. Это соответствует текущему подходу
C++-версии (`-static`), но системные DLL (`kernel32`, `user32`, `d3d11`,
`d2d1`, `dcomp`) всё равно останутся динамическими — это нормально.

## Библиотеки (crates)

Версии не фиксируем вручную: после установки Rust добавляем через `cargo add`,
чтобы получить совместимые актуальные версии.

| Crate | Зачем | Обязательность |
|---|---|---|
| `windows` | Win32, COM, D3D11, DXGI, D2D, DComp, DirectWrite, WIC | 100% |
| `eframe` + `egui` | Окно настроек, контролы, превью | 100% в выбранном стеке |
| `image` | PNG/JPEG/WebP, декодирование и ресайз | 100% |
| `gif` | Кадры, задержки, disposal-режимы GIF | 100%, если нужен GIF |
| `serde` + `toml` | Конфиг и миграция | 100% |
| `tracing` + `tracing-subscriber` | Логи в файл | 100% |
| `anyhow` + `thiserror` | Ошибки и контекст | 100% |
| `crossbeam-channel` | Команды между UI/render/decode потоками | 100% (можно std mpsc) |
| `tray-icon` | Иконка в трее и меню | 100% (или raw Win32) |
| `global-hotkey` | Глобальные горячие клавиши | 100% (или raw Win32) |
| `embed-resource` | Иконка и манифест в exe (build-dependency) | 100% для нормального exe |
| `single-instance` | Один экземпляр приложения | Рекомендуется (или raw Win32) |
| `rfd` | Нативные диалоги выбора файлов | Рекомендуется (или raw Win32) |
| `bytemuck` | Пиксельные буферы без лишних копий | Рекомендуется |
| `directories` | Пути AppData, если не portable | Опционально |
| `slint` | Альтернатива egui для настроек | Опционально |
| `wgpu` | Запасной рендер и будущий overlay | 100% (glow — основной) |
| `tokio` | Асинхронный runtime | Не нужно |
| `parking_lot` | Другой мьютекс | Не нужно, хватит std |
| `windows-sys` | Более низкоуровневые биндинги | Не нужно вместо `windows` |

## Рекомендуемые, но не обязательные инструменты

- VS Code + `rust-lang.rust-analyzer`, `vadimcn.vscode-lldb`, `tamasfe.even-better-toml`.
- `cargo-watch` — автопересборка.
- `cargo-nextest` — быстрые тесты.
- `cargo-deny` / `cargo-audit` — лицензии и уязвимости зависимостей.
- `cargo-bloat` — размер бинарника.
- WinDbg / cdb — нативные падения.
- PIX for Windows, RenderDoc — отладка D3D11/DComp.
- Windows Performance Analyzer, GPUView — CPU/GPU-профилирование.
- Process Explorer / Process Monitor — хендлы, утечки, загрузка DLL.
- Inno Setup или WiX — установщик; для portable-сборки не нужно.

## Что не нужно

- Node.js, npm, Bun — не используются.
- Python — только если захочется вспомогательные скрипты.
- CMake/Ninja — для чистого Rust не нужны; Build Tools может поставить CMake сам.
- Полная Visual Studio IDE — достаточно Build Tools.
- DirectX SDK (June 2010) — не нужен, всё есть в Windows SDK.
- Vulkan SDK — не нужен: для wgpu достаточно драйвера, основной рендер — glow/OpenGL.
- .NET, WinUI, Windows App SDK, WebView2 — не нужны.
- Qt, GTK, wxWidgets — не нужны.
- MSYS2/MinGW для нового проекта — не нужны; Git Bash достаточно. Старый MSYS2 можно оставить для C++-версии.
- Docker/WSL — Win32 UI и D3D удобнее тестировать нативно.
- LLVM/Clang, NASM — не нужны.
- Vulkan/DirectX Shader Compiler — не нужны без собственных шейдеров.

## Тестовые материалы

Нужно заранее собрать в `assets/test/`:

- PNG с прозрачностью, JPEG, статичный GIF.
- Анимированный GIF: обычный, с disposal 2 и 3, с прозрачностью, с задержкой 0.
- Большую картинку 4K/8K и тяжёлый GIF с большим числом кадров.
- Битые и обрезанные файлы.
- Пути с пробелами и не-ASCII символами.
- Разные масштабы Windows: 100%, 150%, 200%.
- Несколько мониторов с разным DPI, если есть возможность.
- Borderless-fullscreen приложение для проверки topmost.
- Сценарии: сон/пробуждение, hot-plug монитора, конфликт хоткея, второй экземпляр.

## Порядок подготовки

1. Установить Rustup и Build Tools.
2. Проверить `rustc`, `cargo`, `cl`, Windows SDK.
3. Запустить `cargo run -p cdo --bin custom-desktop-overlay` в этой папке.
4. Собрать прототип окна `eframe`.
5. Собрать прототип D3D11 + DComp с прозрачным PNG.
6. Только после этого начинать каркас приложения.

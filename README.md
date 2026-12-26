# Custom Desktop Overlay

Лёгкое приложение для Windows, которое показывает выбранное изображение или
анимированный GIF/WebP поверх рабочего стола: прозрачный click-through оверлей
без рамки, фокуса и кнопки на панели задач.

- профили с картинкой, привязкой к процессу, монитором, смещением и масштабом;
- автоматическое переключение профилей по активному окну (событийный
  `SetWinEventHook`, без опроса по таймеру); если ни один профиль не подошёл,
  по умолчанию оверлей скрывается (`fallback_mode = "hide_overlay"`);
- PNG, JPEG, GIF, WebP, BMP, TIFF и ICO; анимированные GIF/WebP, плавное
  масштабирование бикубическим шейдером, позиционирование на выбранном
  мониторе;
- окно настроек на egui/eframe (Profiles, Profile Settings, Hotkeys, General),
  превью и анимация GIF/WebP в настройках;
- глобальные хоткеи, иконка в трее с нативным меню, единственный экземпляр
  приложения; обычный запуск стартует скрытым в трее;
- один переносимый `settings.toml` рядом с exe, атомарная запись и
  восстановление из `.bak`; сохранение при штатном выходе, завершении сеанса
  Windows (shutdown/restart/logoff) и внешнем запросе закрытия.

## Сборка

Требования:

- Windows 10/11 x64;
- Rust stable MSVC (`rust-toolchain.toml` фиксирует stable и компоненты);
- Visual Studio Build Tools 2022 с компонентами MSVC x64/x86 и Windows SDK
  (или Visual Studio с C++ workload).

Сборка release:

```powershell
cargo build --release -p cdo --bin custom-desktop-overlay
```

Готовый файл: `target/release/custom-desktop-overlay.exe` (около 12–13 МБ,
статический CRT из `.cargo/config.toml`, LTO, strip symbols).

Запуск из исходников:

```powershell
cargo run -p cdo --bin custom-desktop-overlay
```

Проверки перед сборкой:

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo build --workspace
```

## Использование

Запустите `custom-desktop-overlay.exe`. Приложение стартует скрытым в трее;
окно настроек открывается из трея, хоткеем `toggle_settings_window` или
повторным запуском exe. Закрытие окна крестиком/Alt+F4 скрывает его в трей;
полный выход — `Quit` в трее или хоткей `quit`. Приложение можно добавлять в
автозапуск Windows: обычный запуск стартует скрытым в трее. При завершении
работы, перезагрузке или выходе из Windows, а также при внешнем запросе
закрытия (например, `taskkill` без `/F`) настройки сохраняются автоматически.

Хоткеи по умолчанию:

| Действие | Комбинация |
| --- | --- |
| Показать/скрыть оверлей | `Alt+H` |
| Показать/скрыть окно настроек | `Alt+S` |
| Следующий профиль | `Alt+N` |
| Выход | `Alt+Q` |

Профили создаются в окне настроек. Привязка к процессу включается в
Profile Settings (`Choose running process...` / `Browse .exe...`). Для
удаления профиля используйте контекстное меню `Remove` или клавишу `Delete`
на выбранной строке списка профилей. Ошибки (изображение, привязка процесса,
хоткеи, восстановление конфига, повторный запуск) показываются модальными
окнами в стиле выбора процесса с кнопками `OK` или `Yes`/`No`; окна
складываются в стек — последняя ошибка показывается первой и не заменяет
уже открытые.

### Конфигурация и логи

- `settings.toml` хранится рядом с exe. Подробное описание всех полей,
  рендера и восстановления конфига: [docs/CONFIG.md](docs/CONFIG.md).
- По умолчанию используется glow/OpenGL; при его недоступности приложение
  автоматически переключается на wgpu (DX12/Vulkan/OpenGL).
- Логи пишутся в `stderr` через `tracing`; уровень задаётся переменной
  `CDO_LOG` (`error`, `warn`, `info`, `debug`, `trace`; по умолчанию `debug`
  в debug-сборке и `info` в release).
- При панике записывается `crash.log` рядом с exe (с backtrace в debug или
  при заданном `RUST_BACKTRACE`).

## Зависимости

Основные крейты (полный список с версиями — в `Cargo.lock`):

| Крейт | Назначение |
| --- | --- |
| `eframe` / `egui` / `glow` | окно настроек, контролы, превью, основной OpenGL-рендер |
| `wgpu` (через `eframe`) | запасной рендер (DX12/Vulkan/OpenGL/Metal) |
| `windows`, `windows-sys` | Win32, COM, D3D11, DirectComposition, трей, хоткеи, мониторы |
| `image` | декодирование PNG, JPEG, GIF, WebP, BMP, TIFF, ICO и кадров анимации |
| `serde`, `toml` | конфигурация |
| `thiserror` | типизированные ошибки |
| `tracing`, `tracing-subscriber` | логирование в stderr |
| `rfd` | нативные диалоги выбора файлов |
| `raw-window-handle` | безопасная обёртка нативной ручки окна |

## Структура

Проект — Cargo workspace:

- `crates/cdo-core` — кроссплатформенный домен: конфиг, геометрия, хоткеи,
  GIF/WebP-анимации и изображения, идентификаторы, правила переключения профилей;
- `crates/cdo-platform` — безопасные трейты и DTO платформы, `StubPlatform`
  для не-Windows сборок;
- `crates/cdo-platform-windows` — Win32/COM-реализация (трей, хоткеи,
  оверлей, мониторы, процессы, single instance); единственный крейт с
  `unsafe`, публичный API безопасный;
- `crates/cdo-ui` — egui-представления и кэш превью;
- `crates/cdo-app` — оркестрация сервисов, event loop, выбор рендера и
  fallback, логирование и crash hook;
- `crates/cdo` — тонкий composition root и сборка `custom-desktop-overlay.exe`.

## Другие ОС

Цель текущего релиза — Windows. Переносимые крейты (`cdo-core`,
`cdo-platform`, `cdo-ui`, `cdo-app`) собираются под Linux/macOS; там
composition root подключает `StubPlatform`: окно настроек и профили работают,
а трей, глобальные хоткеи и нативный оверлей недоступны. Для полноценной
поддержки другой ОС добавляется отдельный `cdo-platform-<os>` с той же
безопасной реализацией трейтов `cdo-platform`.

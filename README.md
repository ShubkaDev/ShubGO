<div align="center">

# ShubGO

**Сверхбыстрая передача файлов рядом и встроенный просмотрщик любых форматов — в одном Android-приложении.**

[![Android](https://img.shields.io/badge/Android-8.0%2B%20(API%2026)-3DDC84?logo=android&logoColor=white)](#)
[![Kotlin](https://img.shields.io/badge/Kotlin-2.0%20%C2%B7%20Jetpack%20Compose-7F52FF?logo=kotlin&logoColor=white)](#)
[![Rust](https://img.shields.io/badge/Core-Rust-orange?logo=rust&logoColor=white)](#)
[![Release](https://img.shields.io/github/v/release/ShubkaDev/ShubGO?label=release&color=2ea44f)](https://github.com/ShubkaDev/ShubGO/releases)
[![Downloads](https://img.shields.io/github/downloads/ShubkaDev/ShubGO/total?color=blue)](https://github.com/ShubkaDev/ShubGO/releases)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

[Возможности](#возможности) · [Протоколы](#три-протокола--один-qr-код) · [Просмотрщик](#встроенный-просмотрщик) · [Архитектура](#архитектура) · [Сборка](#сборка-из-исходников)

</div>

---

## Что такое ShubGO

ShubGO — нативное Android-приложение для передачи файлов напрямую между устройствами (без облака и интернета) и их просмотра сразу после получения. Вся тяжёлая логика — сеть, криптография, упаковка ZIP, парсинг QR, синтаксическая подсветка и разбор офисных документов и архивов — написана на **Rust** (`core-rust`) и подключена к **Kotlin** через **UniFFI**. Интерфейс полностью построен на **Jetpack Compose** (Material 3).

> Один «умный» QR-код открывает сразу три пути передачи: собственное приложение ShubGO, стандартный Quick Share на Android/Windows и любой браузер.

---

## Возможности

### Три протокола — один QR-код

| Протокол | Крейт | Транспорт | Получатель |
| :--- | :--- | :--- | :--- |
| **№1 · ShubGO Fast** | `shubgo_fast` | TCP 9000 + Wi‑Fi | Приложение ShubGO |
| **№2 · Quick Share** | `shubgo_quickshare` | mDNS + BLE + TCP | Android, Windows, macOS |
| **№3 · ShubGO Web** | `shubgo_web` | HTTP/WebSocket 8080 | Любой браузер |

**Протокол №1 — ShubGO Fast**
- Режим крупных файлов: zero-copy `sendfile()`, 4–8 параллельных TCP-потоков, докачка по смещению, контроль целостности BLAKE3.
- Режим множества мелких файлов: эфемерная пара X25519 + HKDF-SHA256, потоковая сборка ZIP (`async_zip`) без временного архива на диске, шифрование кадров по 64 КБ algo ChaCha20-Poly1305, приёмный пайплайн «расшифровка → распаковка» сразу в папку загрузок.
- Прямая точка доступа: `LocalOnlyHotspot` у отправителя и `WifiNetworkSpecifier` у получателя.

**Протокол №2 — Quick Share**
- mDNS-сервис `_FC9F5ED42C8A._tcp.local.` с TXT-записью `n`, BLE-мост через `BluetoothLeAdvertiser`/`BluetoothLeScanner` (UUID `0xFEF3` и `0xFE2C`).
- Рукопожатие UKEY2 (P-256), генерация 4-значного PIN-кода и карточка подтверждения в Compose.
- Разбор QR `https://quickshare.google/qrcode#key=…` (HKDF-SHA256, AES-128-GCM для скрытого имени), потоковая передача в Protobuf-фреймах.
- При выборе более 30 файлов они автоматически упаковываются в обычный `.zip`, который откроется системным проводником получателя.

**Протокол №3 — ShubGO Web**
- Встроенный Axum-сервер на порту 8080 со SPA-страницей, вшитой через `include_str!()`.
- `Accept-Ranges: bytes` и `206 Partial Content`, эндпоинт `GET /download-all.zip` потоково собирает архив через `async_zip`.
- WebSocket `/ws` для живого прогресса на экране отправителя и `POST /upload` для загрузки файлов с ПК или iPhone на телефон.
- В браузере: скачивание чанками по 4 МБ в **OPFS** без нагрузки на RAM, сохранение через `Blob` + `<a download>` и мгновенная очистка, а также тройная защита от выгрузки вкладки Chrome на Android — **Media Session API**, **Web Locks API** и **Screen Wake Lock API**.

### Защита от выгрузки в фоне
- `ShubGoTransferService` — foreground-сервис с типами `dataSync|connectedDevice` и живым уведомлением: прогресс-бар, скорость, имя файла и кнопка «Отменить».
- На время активной сессии удерживаются `PowerManager.WakeLock` (`PARTIAL_WAKE_LOCK`) и `WifiManager.WifiLock` (`WIFI_MODE_FULL_HIGH_PERF`).

### Встроенный просмотрщик
- **PDF** — системный `PdfRenderer` с кешем страниц, зумом и навигацией.
- **Текст и код** — потоковое чтение огромных файлов окнами по смещениям в Rust, подсветка синтаксиса `syntect` (спаны прямо для Compose `AnnotatedString`).
- **Markdown** — нативный рендеринг (`pulldown-cmark` → HTML → `Spanned` в Compose).
- **HTML** — изолированный `WebView` с отключённым JavaScript и доступом к файлам.
- **Медиа** — Coil с `coil-gif`/`coil-svg`, Pinch-to-Zoom и EXIF; AndroidX Media3 (ExoPlayer) для видео и аудио.
- **Офис** — DOCX/PPTX/ODT/ODP/RTF конвертируются в HTML на Rust; XLS/XLSX/ODS показываются многолистовой таблицей в Compose через `calamine`.
- **Архивы** — просмотр содержимого ZIP/7Z/TAR/TGZ/GZ без полной распаковки; запись извлекается в кеш и открывается во вложенном просмотрщике в один тап.

---

## Скриншоты

> Добавьте сюда скриншоты экранов: главный экран, отправка с QR-кодом и радаром Quick Share, приём с PIN-карточкой, просмотрщик документов.

---

## Архитектура

```mermaid
flowchart TB
    subgraph UI["Jetpack Compose UI"]
        Home["Главный экран"]
        Send["Отправка: QR + Quick Share радар"]
        Recv["Приём: QR-сканер + PIN"]
        Viewer["ViewerScreen: PDF / код / медиа / офис / архивы"]
    end

    subgraph Kotlin["Kotlin / Android"]
        Bridge["CoreBridge"]
        Wifi["DirectWifiController"]
        Ble["BleQuickShareController"]
        Service["ShubGoTransferService"]
    end

    subgraph Rust["Rust core (UniFFI)"]
        Core["shubgo_core: сессии, QR, батч-план"]
        Fast["shubgo_fast: протокол №1"]
        QS["shubgo_quickshare: протокол №2"]
        Web["shubgo_web: протокол №3"]
        ViewerR["shubgo_viewer: просмотрщик"]
    end

    Home & Send & Recv & Viewer --> Bridge
    Send --> Wifi & Ble
    Bridge --> Core
    Core --> Fast & QS & Web & ViewerR
    Service --> Bridge
```

### Крейты Rust

| Крейт | Назначение |
| :--- | :--- |
| `shubgo_core` | UniFFI-фасад, менеджер сессий, диспетчер батч-плана, QR-парсер |
| `shubgo_fast` | Протокол №1: `sendfile`, X25519, ChaCha20-Poly1305, потоковый ZIP |
| `shubgo_quickshare` | Протокол №2: UKEY2, mDNS, BLE-мост, QR/HKDF, Protobuf |
| `shubgo_web` | Протокол №3: Axum, SPA, Range/206, WebSocket, upload |
| `shubgo_viewer` | Классификация файлов, текст, `syntect`, Markdown, `calamine`, архив‑движки |

### Структура репозитория

```text
.
├── app/                              Android-модуль (Kotlin, Compose)
│   └── src/main/java/ru/shubka/shubgo/
│       ├── core/                     CoreBridge, обёртки UniFFI
│       ├── hardware/                 DirectWifiController, BleQuickShareController
│       ├── qr/                       QR-сканер (CameraX + ML Kit)
│       ├── service/                  ShubGoTransferService
│       └── ui/                       Экраны и компоненты Compose
├── core-rust/                        Rust-workspace
│   ├── crates/                       shubgo_core, shubgo_fast, shubgo_quickshare,
│   │                                 shubgo_web, shubgo_viewer
│   └── scripts/                      Сборка и проверки в WSL
├── gradle/                           Version catalog
├── build.gradle.kts
└── settings.gradle.kts
```

---

## Установка

1. Скачайте готовый APK со вкладки [Releases](https://github.com/ShubkaDev/ShubGO/releases):
   - `ShubGO-0.1.0-release.apk` — подписанная release-сборка (рекомендуется);
   - `ShubGO-0.1.0-debug.apk` — отладочная сборка.
2. Разрешите установку из неизвестных источников и установите приложение.
3. Дайте разрешения на камеру, Nearby Wi‑Fi и Bluetooth (для поиска устройств и QR-сканера).

---

## Сборка из исходников

### Требования
- JDK 17, Android SDK (`compileSdk 36`), Android NDK r27
- Rust (stable), `cargo-ndk`, цели `aarch64-linux-android` и `armv7-linux-androideabi`

### Android
```bash
./gradlew :app:assembleDebug
./gradlew :app:assembleRelease
```

При желании можно собирать Rust-ядро автоматически перед сборкой:
```bash
./gradlew :app:assembleDebug -Pshubgo.buildRust=true
```

### Подпись release-сборки
Создайте `keystore.properties` в корне проекта (файл добавлен в `.gitignore`):

```properties
storeFile=/path/to/keystore.jks
storePassword=...
keyAlias=...
keyPassword=...
```

### Rust-ядро и биндинги
Скрипты рассчитаны на WSL/Linux:

```bash
# libshubgo_core.so для arm64-v8a и armeabi-v7a в app/src/main/jniLibs
bash core-rust/scripts/build-android.sh release

# перегенерация Kotlin-биндингов UniFFI
bash core-rust/scripts/wsl-bindings.sh

# тесты
bash core-rust/scripts/check.sh test -p shubgo_core -p shubgo_viewer
```

---

## Ограничения

- Устаревшие двоичные форматы `.doc` и `.ppt` встроенным просмотрщиком не открываются.
- Из архивов поддерживаются ZIP, 7Z, TAR, TGZ и GZ; RAR пока не поддерживается.
- Прямая точка доступа 5 ГГц создаётся через публичный `LocalOnlyHotspot` (полоса выбирается системой).

---

## Лицензия

Проект распространяется под лицензией **MIT** — см. файл [LICENSE](LICENSE).

<div align="center">

Сделано с вниманием к скорости, приватности и деталям.

</div>

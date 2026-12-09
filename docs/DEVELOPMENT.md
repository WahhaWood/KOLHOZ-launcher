# KOLHOZ Launcher: разработка

Для игроков есть [README](../README.md). Здесь сборка и устройство. Лаунчер: Tauri 2 (Rust) + Svelte 5. Он сам ставит
Minecraft с Fabric Loader (Java от Mojang, клиент, библиотеки, ассеты, профиль Fabric), кладёт моды пака, берёт сессию у
сервиса аккаунтов и одной кнопкой доводит до игры на сервере KOLHOZ.

## Команды

```sh
npm install
npm run dev                      # только интерфейс в браузере, вместо Rust — src/lib/mock.ts
npx tauri dev                    # окно лаунчера с настоящим ядром
npm run check                    # svelte-check
(cd src-tauri && cargo test)     # тесты ядра
npx tauri build --bundles appimage > build.log 2>&1; tail -n 40 build.log
```

`target/` в debug занимает несколько гигабайт; при нехватке места собирайте в tmpfs:
`CARGO_TARGET_DIR=/tmp/wcraft-target npx tauri build ...`.
Windows с Linux: `scripts/build-windows.sh` (в основном репозитории проекта) кладёт один файл `dist/KOLHOZ.exe`.
Цель MSVC через `cargo-xwin`, поэтому загрузчик WebView2 и vcruntime линкуются статически, DLL рядом не нужны.
Без WebView2 Runtime лаунчер предлагает скачать установщик Microsoft.

Живая установка (по запросу, `--ignored`, около 1 ГБ): `WCRAFT_FABRIC_ROOT=<папка> cargo test -- --ignored installs_and_starts`.

## Карта

| Файл | Что в нём |
|---|---|
| `src-tauri/wcraft.json` | сборка: адрес сервера, версии Minecraft и Fabric Loader (`fabric`), имя instance |
| `src-tauri/src/fabric.rs` | установка игры по sha1, моды пака, статус, `setup` и `play` (сессия из `/api/join`, authlib-injector) |
| `src-tauri/src/task.rs` | события в окно, отмена, запуск процесса с выводом в журнал |
| `src-tauri/src/skins.rs` | библиотека скинов; стандартные вшиты из `src-tauri/skins/` |
| `src-tauri/src/shaders.rs` | шейдеры (Iris): `shaderpacks/`, включение в `config/iris.properties`; вкладка видна, когда Iris в паке |
| `src-tauri/src/resources.rs` | ресурспаки: `resourcepacks/`, включение — `resourcePacks` в `options.txt` |
| `src-tauri/src/modrinth.rs` | каталог шейдеров, ресурспаков и модов с Modrinth |
| `src-tauri/src/mods.rs` | моды игрока в `mods/`: установка с Modrinth с зависимостями, выкл — `.jar.disabled`, обновление при смене версии игры |
| `src-tauri/src/ping.rs` | статус сервера (Server List Ping) |
| `src-tauri/src/update.rs` | самообновление: подписанный `latest.json` с сервиса, замена .exe / AppImage |
| `src-tauri/src/lib.rs` | команды Tauri, поведение окна во время игры |
| `src/lib/state.svelte.ts` | состояние интерфейса и действия |
| `src/lib/skin.ts` | картинки скинов для карточек, проверка загружаемого PNG |
| `src/pages/` | Играть, Скины, Шейдеры и ресурспаки, Настройки, Журнал |

Данные лаунчера: `~/.local/share/wcraft-launcher` (Windows: `%APPDATA%\wcraft-launcher`),
переопределяется `WCRAFT_HOME`.

Скриншоты страниц без окна: `npm run dev`, затем
`firefox --headless --screenshot out.png "http://localhost:1420/?shot&page=skins"`
(параметры мока: `fresh`, `offline`, `click`, `busy`, `defaults`, `shaders`).

## Что здесь публично и почему это безопасно

Лаунчер открыт целиком. Секретов в нём нет: аккаунты, вайтлист, сессии и проверка версии лаунчера
решаются на сервере, клиент ничему не доверяет. Самообновление проверяет Ed25519-подпись манифеста
ключом KOLHOZ (в `src-tauri/src/update.rs` лежит только публичный ключ), так что форк с чужим
адресом на игроков KOLHOZ не влияет. Официальные сборки — только из Releases этого репозитория.

Скриншоты для README: `npx vite --port 1431 --strictPort`, затем `scripts/shot.sh play "page=play"` (ещё `skins`, `shaders&shaders`,
`settings`, `play&fresh`; для шейдеров и скинов ждать 12-20 секунд). Скрипт снимает окно 1180×740 настоящим Firefox на отдельном
Xvfb с программным WebGL, поэтому 3D-игрок виден и экраны не трогаются. Порт 1431, чтобы не мешать `npm run tauri dev` на :1420.

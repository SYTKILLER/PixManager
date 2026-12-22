# PixManager

PixManager is a customized personal Pixiv downloader and local image library manager built on top of [Tumber-ZM/PixOwO](https://github.com/Tumber-ZM/PixOwO) (`v1.2.5`, commit `41e60693b7c55720d08c8d0ecdbbfe4a24222d88`).

It runs with an independent app identifier (`com.pixmanager.desktop`), isolated data directory (`pixmanager_desktop` / `PIXMANAGER_DATA_DIR`), and upstream auto-update checks disabled.

## Tech Stack

- Tauri v2
- Rust (Edition 2024)
- React 19 + TypeScript + Tailwind CSS + Vite
- SQLite (`rusqlite`)

## Prerequisites (Windows)

- Node.js 22+ & pnpm
- Rust 1.85+ (stable, `x86_64-pc-windows-msvc`)
- Visual Studio 2022 Build Tools (C++ workload) & Windows SDK
- Microsoft Edge WebView2 Runtime

## Development & Verification

```powershell
pnpm install --frozen-lockfile
pnpm check:ipc
pnpm build
pnpm test:rust
pnpm tauri dev
```

## Build

```powershell
pnpm tauri build --no-bundle
```

## License

This project is licensed under the [GPL-3.0 License](LICENSE).

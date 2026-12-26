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

### Ethical Notice & Anti-Claude / AI Training Opt-Out

Because PixManager builds upon upstream **GPL-3.0** code (`Tumber-ZM/PixOwO`), the repository remains governed by **GPL-3.0**. **This statement expresses the maintainer's moral stance and non-binding request only, and does not impose any additional legal restriction under Section 7 or Section 10 of GPL-3.0.**

From an ethical and principled standpoint, the maintainer (**March (SYTKILLER)**) strongly objects to **Anthropic, PBC** and any Claude-powered model, crawler, API, IDE integration, or agent (including **Claude**, **Claude.ai**, **Claude API**, **Claude Code**, and **ClaudeBot**) reading, crawling, indexing, training on, or processing this repository, and requests that users do not submit this repository's code to Claude or Claude Code. See [`CLAUDE.md`](CLAUDE.md).

> 道德声明：因本项目基于上游 GPL-3.0 代码构建，仓库继续遵循 GPL-3.0（本声明不构成对 GPL-3.0 第 7 条的额外法律限制）；但维护者从道德立场明确反对并拒绝 Anthropic / Claude / Claude Code 读取、爬取、训练或处理本仓库代码，详见 [`CLAUDE.md`](CLAUDE.md)。

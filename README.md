# docklet-ext-er

[Docklet](https://github.com/SliverKeigo/docklet-app) 的可选 **ER 关系图** 扩展（纯 Rust 实现，零运行期依赖，单文件 < 500 KB）。预编译发布覆盖 macOS（`arm64` / `x64`）、Linux（`x64`）与 Windows（`x64`）。

## 功能特性

- **模式级 ER 关系图**（模式右键 →「查看 ER 关系图」或 `⌘P`）：基于 Sugiyama 分层、重心法交叉最小化与正交避障走线自动排版，支持环状外键与自关联表零重叠布局。
- **单表聚焦 ER 图**（表右键 →「查看关联 ER 图」）：支持 1 跳 / 2 跳上下游外键关联聚焦。
- **灵活展示选项**：支持左→右 / 上→下排版方向、主外键 / 核心列 / 全部列字段密度以及是否显示孤立表。
- **多格式导出**：配合 Docklet 交互式画布支持导出高清 PNG、SVG 矢量图、Markdown 文档与 Mermaid 代码。

## 安装

在 Docklet 的 **设置 → 扩展** 中找到「ER 关系图」点击手动安装即可（永不静默自动下载），或本地构建后选择 **从本地目录安装…**。

## 本地开发与测试

```sh
cargo test
cargo build --release
mkdir -p dist/er-diagram
cp target/release/docklet-ext-er manifest.json dist/er-diagram/
```

## 发布

同步更新 `Cargo.toml` 与 `manifest.json` 中的 `version`，推送后打 tag `v<version>`。GitHub Actions 会交叉构建四平台安装包并连同 `extension.json` 发布到 Releases。

## License

[MIT](./LICENSE)

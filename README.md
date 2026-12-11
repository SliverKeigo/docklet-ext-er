# docklet-ext-er

[Docklet](https://github.com/SliverKeigo/docklet-app) 的可选 **ER 关系图** 扩展（纯 Rust 实现，零运行期依赖）。

## 功能

- **模式级 ER 关系图**（模式右键 →「查看 ER 关系图」）：基于 Sugiyama 分层、重心法交叉最小化与正交避障走线自动排版。
- **单表聚焦 ER 图**（表右键 →「查看关联 ER 图」）：支持 1 跳 / 2 跳上下游关联聚焦。
- **多格式导出**：配合 Docklet 通用画布支持导出 2x Retina PNG、SVG 矢量图、Markdown 文档与 Mermaid 代码。

## 本地构建与安装

```sh
cargo build --release
mkdir -p dist/er-diagram
cp target/release/docklet-ext-er manifest.json dist/er-diagram/
```

然后在 Docklet 中打开 **设置 → 扩展 → 从本地目录安装…**，选择 `dist/er-diagram` 目录即可启用。

## License

[MIT](./LICENSE)

# 应用图标源文件

图标由本目录的 SVG 导出，画布均为 1024 × 1024。设计以纯白底面衬托双切面深墨色笔尖「A」与钴蓝压感扫笔，所有路径均为纯布尔切割的三次贝塞尔曲线（无遮罩、无白色遮挡块），不含高光与发光等效果，由系统（如 macOS 的 Liquid Glass）自行叠加材质与光影。

| 文件 | 内容 | 用途 |
| --- | --- | --- |
| `background.svg` | 背景层：纯白满铺、不透明 | Icon Composer 等分层图标的背景层 |
| `foreground.svg` | 前景层：笔尖「A」与钴蓝压感扫笔，真透明背景、无遮罩 | 分层图标的前景层 |
| `store.svg` | 背景与前景合成的方形，无圆角 | 由系统或商店自行裁切圆角的场景，如 App Store 与应用商店素材 |
| `icon.svg` | 连续曲率圆角（超椭圆）图标，四周留 24 px | Windows 与 Linux 安装包图标 |
| `icon-small.svg` | 针对小尺寸放大加粗并优化笔缝与扫笔的同一图形，四周留 12 px | 16 与 24 px，如标题栏与任务栏小图标 |
| `tray.svg` | 与 `icon-small.svg` 同一笔尖，白色圆角底面铺满画布，字形放大到约 86% | Windows 与 Linux 托盘图标，导出为 32 × 32 的 `assets/icons/tray.png` |
| `tray-template.svg` | 同一笔尖的纯黑单色剪影，透明背景，扫笔四周切出透明间隙，笔缝与笔孔放大以适配小尺寸 | macOS 菜单栏模板图标，导出为 36 × 36 的 `assets/icons/tray-template.png` |
| `icon-macos.svg` | 按 macOS 824 px 网格放置并带柔和投影的图标 | macOS `.icns` |

## 重新导出

1. 把各 SVG 渲染为 1024 × 1024 的透明 PNG。
2. 在 `frontend` 目录运行 `npx tauri icon <icon.png> -o <临时目录>`，把其中的桌面图标（PNG 与 `icon.ico`）复制到 `assets/icons`。
3. 用 `icon-macos.png` 再运行一次，只取其中的 `icon.icns`。
4. 重新打包 `icon.ico`：16 与 24 px 帧取自 `icon-small.png`，其余尺寸取自 `icon.png`。
5. 把 `tray.svg` 渲染为 32 × 32 的透明 PNG，保存为 `assets/icons/tray.png`；托盘在编译时嵌入该文件。
6. 把 `tray-template.svg` 渲染为 36 × 36 的透明 PNG，保存为 `assets/icons/tray-template.png`。macOS 菜单栏图标高 18 pt，36 px 对应 Retina 屏的 2 倍像素；系统只读取 alpha 通道并按浅色、深色菜单栏与选中状态着色，因此图形只能用纯黑与透明。

本应用只面向桌面平台，生成结果中的 `android/` 与 `ios/` 不需要保留。

## 上架商店

- **Mac App Store**：在 Icon Composer 中导入 `background.svg` 与 `foreground.svg`，生成支持深色、透明与着色外观的分层图标。Apple 要求提供无遮罩的方形图层，由系统裁切圆角。
- **Microsoft Store**：应用图标随安装包提供；商店列表所需的方形徽标从 `icon.svg` 按 Partner Center 要求的尺寸导出。
- **其他会自动加圆角的商店**：从 `store.svg` 按商店要求的尺寸导出，不要自行加圆角。

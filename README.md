<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/banner-dark.webp">
  <source media="(prefers-color-scheme: light)" srcset="assets/banner-light.webp">
  <img src="assets/banner-light.webp" alt="AirSlate PC Server" width="100%">
</picture>

<br>

[![Release](https://img.shields.io/github/v/release/2doright/airslate-pc-server?label=Release)](https://github.com/2doright/airslate-pc-server/releases) [![Downloads](https://img.shields.io/github/downloads/2doright/airslate-pc-server/total?label=Downloads)](https://github.com/2doright/airslate-pc-server/releases) [![License](https://img.shields.io/github/license/2doright/airslate-pc-server?label=License)](LICENSE) [![Harmony Download](https://img.shields.io/badge/Harmony-Download-CF0A2C?style=flat&logo=huawei&logoColor=white)](https://appgallery.huawei.com/app/detail?id=com.walkshadow.airslate&channelId=SHARE&source=appshare)

[![开发规划](https://img.shields.io/badge/开发规划-Roadmap-d29922?logo=github&logoColor=white)](https://github.com/2doright/airslate-pc-server/discussions/23) [![交流讨论](https://img.shields.io/badge/交流讨论-Discussions-8250df?style=flat&logo=github&logoColor=white)](https://github.com/2doright/airslate-pc-server/discussions)

AirSlate 把鸿蒙设备变成电脑的数位板。鸿蒙端安装 **AirSlate**，电脑端安装 **PC Server**，两者连接后即可在电脑上用笔绘画，支持压感、手势快捷键和径向菜单。PC Server 支持 Windows、macOS 和 Linux。

## 快速开始

视频教程：[Bilibili](https://www.bilibili.com/video/BV1nkMi6fEXA) · 更多内容：[Bilibili 主页](https://space.bilibili.com/663096739) · [小红书主页](https://www.xiaohongshu.com/user/profile/655c2ab1000000000202b57e)

1. **安装**：鸿蒙设备安装 [AirSlate](https://appgallery.huawei.com/app/detail?id=com.walkshadow.airslate&channelId=SHARE&source=appshare)，电脑安装 [PC Server](https://github.com/2doright/airslate-pc-server/releases)。本文的界面与操作说明对应 PC Server 2.0 及以后的版本。

   - macOS 首次打开需要授权，见 [macOS 指南](docs/macos/README.md)。
   - Linux 直接运行 AppImage 时，需要按「连接」页顶部的提示完成一次权限设置；deb 与 rpm 安装包会自动完成。
2. **连接**：打开 PC Server 的「连接」页，任选一种方式：
   - **无线**：两端连接同一个局域网，在 AirSlate 中输入「无线连接」卡片上的电脑地址。
   - **有线**：打开「有线连接」开关，用数据线连接电脑与鸿蒙设备，在 AirSlate 中发起有线连接并授权。

   <img src="assets/screenshots/connection.webp" alt="连接页的无线连接与有线连接" width="720">

3. **开始绘画**：连接成功后，AirSlate 进入数位板界面，打开电脑上的绘图软件即可使用。

遇到问题时，先查看下方的 [常见问题](#常见问题)。

## 界面

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/overview-dark.webp">
  <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/overview-light.webp">
  <img src="assets/screenshots/overview-light.webp" alt="PC Server 主界面" width="100%">
</picture>

- **侧边栏**集中了所有入口：「模式」下是数位板的「连接」「笔与压感」「快捷键」三页，以及即将推出的触控板和键盘模式；下方是「设置」与「关于」。
- 侧边栏可以收起为图标栏，鼠标移入时自动展开。点击顶部按钮或按 `Ctrl+B`（macOS 为 `⌘B`）可固定展开。
- 侧边栏底部显示连接状态，已连接时可以直接断开。
- 界面跟随系统切换浅色与深色。

## 功能

### 连接

- **无线连接**：显示电脑的局域网地址，可一键复制；地址变化后可手动刷新。
- **有线连接**：通过数据线连接，状态实时显示；连接中断时可重新连接。
- **显示器**：选择笔输入映射到哪一台显示器。

### 笔与压感

**压感曲线**决定“笔尖压力”如何换算成“输出压感”。拖动曲线上的两个控制点可以微调，也可以直接选用预设：

<img src="assets/screenshots/pressure-curve.webp" alt="压感曲线" width="800">

| 预设 | 效果 | 适合 |
| --- | --- | --- |
| 线性 | 输出与输入基本一致 | 先做基准测试 |
| 轻柔 | 轻压也容易出笔 | 觉得默认太重 |
| 扎实 | 用力才输出高压感 | 容易下笔过重 |
| S 型 | 中段变化更明显 | 追求层次变化 |

同一页还有以下选项：

- **智能落笔校准**：悬浮稳定对准后再落笔时，修正落笔瞬间的小幅跳动，让笔迹从悬浮光标处开始。
- **鼠标输出兼容模式**（Windows）：让只认鼠标的应用也能接收笔输入，开启期间没有压感。
- **降低延迟**：笔迹积压时，可以合并悬浮轨迹点、只保留最新的移动点，或让新笔落下时立即接管。

### 快捷键

把鸿蒙端的笔和手势映射为电脑上的按键。

<img src="assets/screenshots/shortcuts.webp" alt="快捷键页" width="800">

- **预设**：在页面右上角切换。可以为不同软件各建一套，也可以把当前预设恢复为默认。
- **映射类别**：笔、点击、平移、捏合、旋转、速划和长按。
- **录入**：点击按键区域，再按下组合键。录入中再次点击可以取消。
- **特殊动作**：录入时可以改选鼠标左键、鼠标右键、按手势坐标移动或按住鼠标键移动。可选项取决于手势本身。

### 径向菜单

把「平移」下的双指或三指设为特殊动作「径向菜单」，即可用平移手势呼出菜单，快速触发常用操作。

<img src="assets/screenshots/radial-menu.webp" alt="径向菜单" width="800">

- **内环**：上下左右四个按键，可以拖动交换位置。
- **外环**：8 个方向，每个方向可以录入不同的组合键。
- 关闭内环后，平移手势直接作用于外环。

## 常见问题

### 无线连接不上

两端必须在同一个局域网中。请确认电脑和鸿蒙设备连接的是同一个网络，并且路由器没有开启设备隔离（访客网络通常会开启）。

### 有线连接不上

- Linux 直接运行 AppImage 时，先完成「连接」页顶部提示的一次性权限设置，再重新连接设备。
- 其余情况，点击「有线连接」卡片上的 **?**，按提示在「设置」中填写当前设备的 USB 设备接口，再重新连接。

### 光标能移动，但没有压感（Windows）

把绘图软件的数位板输入方式切换为 **TabletPC / Windows Ink**。CSP、SAI2 等软件默认使用 WinTab，需要手动切换。

### 某个应用只认鼠标（Windows）

在「笔与压感」页开启 **鼠标输出兼容模式**。该模式立即生效，开启期间没有压感。

### 光标能移动，但在游戏中无法点击或绘画（Windows）

不要以管理员身份运行游戏。Windows 不允许普通权限的程序向管理员权限的窗口发送输入。

### Linux 上没有反应

直接运行 AppImage 时，需要完成「连接」页顶部提示的一次性权限设置：复制其中的命令到终端运行，然后重新连接设备。deb 与 rpm 安装包会自动完成这一步。

### macOS 上没有反应

需要在「系统设置 → 隐私与安全性 → 辅助功能」中授权 PC Server，详见 [macOS 指南](docs/macos/README.md)。

## Star History

[![Star History Chart](./assets/star-history.svg)](https://www.star-history.com/?repos=2doright%2Fairslate-pc-server&type=date&legend=top-left)

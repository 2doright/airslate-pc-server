## 编程原则
- Zero-up refactor, breaking changes. NEVER write defensive, fallback, or patch code. Disregard backward compatibility and unreasonable legacy structures.
- Runtime truth, no fake compile passes. NEVER optimize for build-green status by adding patches, fake flags, placeholder transitions, or exception wrappers.
- Event-sourced facts, no simulation. Store state must describe facts, not hopes.
- Root-cause fixing, no symptom-patching

## 技术栈
- Rust + Tauri v2，目标平台 Windows、macOS、Linux（GNOME/KDE，X11 与 Wayland）
- 前端目录: `frontend/`
- 在commit 里面不要提任何ai

## Rust Skills
本项目通过 `.rust-skills` Git submodule 使用
[`actionbook/rust-skills`](https://github.com/actionbook/rust-skills)。所有 Rust 问题、实现和代码审查任务都必须使用该 Skill路由问题，遵循相关 Skill 的实现、检查和测试要求。

## 实现与验证
代码编写完成后更新`CHANGELOG.md`
随后通过PR进行远程CI验证(除非用户表示要本地进行)
### CI调试
- 修改项目工程代码后必须通过PR执行一系列远程真实语法检查、测试等
- 仅当用户明确表示本地build时，才进行build

## 命令
前端检查:npm --prefix ./frontend run build
编译:cargo tauri build
语法检查:cargo check
测试:cargo test
## 发布
- release：`major.minor.patch`tag触发
- prelease：tag`major.minor.patch-beta.N`tag触发
- 发布时同步维护版本号，push tag前的版本号变更直接强制push无需pr流程。
- Windows MSI 打包时，映射 beta.N -> major.minor.patch.N，正式版无需后缀
- 发布文本：文本结构参考历史release。其中的重要更新部分是主要不同的地方，禁止从开发者角度描述，需要从用户的角度描述，禁止描述开发细节；各点内容不允许耦合，彼此应当毫不相关，文本精简凝练短小清晰。

## 相关文档
- Linux 笔输注入：Kernel `uinput` 文档（Documentation/input/uinput.rst）、libinput tablet support
- Windows API 笔输相关文档介绍：`docs/winapi/index.md`（仅 Windows 后端参考）
- Rust for Windows API：<https://microsoft.github.io/windows-docs-rs/doc/windows/>（仅 Windows 后端参考）

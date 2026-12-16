# macOS

## 安装与首次打开

1. 打开下载的 `.dmg`，把 **AirSlate PC Server** 拖入「应用程序」，之后始终从「应用程序」启动，不要直接在 `.dmg` 里运行。
2. 首次打开若提示“无法验证开发者”：前往「系统设置 → 隐私与安全性」，在页面底部点击「仍要打开」。
   发布包使用项目自己的固定证书签名，没有经过 Apple 公证，因此只有第一次打开需要这一步。

## 输入控制权限

不同版本的 macOS 在「系统设置 → 隐私与安全性」中对该权限的命名不同：

- **macOS 26 及更早**：辅助功能（`Accessibility`）
- **macOS 27.0 – 27.2**：设备控制和数据访问（`Device Control and Data Access`）
- **macOS 27.3 及更新**：系统与应用保护覆盖（`System & App Protection Override`）

授权步骤：

- 触控笔和快捷键只需要上述权限，不需要「输入监控」。
- 首次连接设备时系统会请求授权：在「系统设置 → 隐私与安全性」对应列表中打开 **AirSlate PC Server**（macOS 27.3+ 如需全局书写请选择全局控制），然后完全退出（托盘菜单“退出程序”）并重新打开应用。
- 之后的版本更新会保留该授权，无需重复操作。

### 从 1.8.1 及更早版本升级

旧版本没有完整签名，列表里旧的 AirSlate 条目对新版本无效（表现为开关已打开但无法书写，只有从终端启动才能用）。只需处理一次：

1. 在上述权限列表中选中 **AirSlate PC Server**，点击「−」删除；
   或在终端执行 `tccutil reset Accessibility com.airslate.pcserver`。
2. 重新打开应用，按上面的步骤重新授权并重启应用。

## 维护者：发布签名

### 原理

macOS 的 TCC（隐私权限数据库）按代码签名的 designated requirement（DR）识别被授权的应用：

- 未签名 bundle：可执行文件只有链接器生成的 ad-hoc 签名，没有绑定 `Info.plist` 与资源，TCC 无法把权限归属到 `com.airslate.pcserver`。从终端启动时负责进程是 Terminal，所以只有终端启动能注入输入。
- ad-hoc 签名（`signingIdentity: "-"`）：DR 是 `cdhash`，每次构建都变，每次更新后授权失效。
- 固定自签名证书：DR 绑定 `identifier "com.airslate.pcserver"` 与证书 SHA-1（`certificate leaf/root = H"…"`），跨版本不变，授权在更新后保留。不需要 Apple Developer Program、Developer ID 或公证。

### 一次性配置

需要 OpenSSL 3（Linux、macOS 或 Windows 的 Git Bash 均可，不需要 Mac）。

```bash
bash scripts/macos/create-release-signing-identity.sh
git add assets/macos/release-signing.pem
```

在 GitHub「Settings → Secrets and variables → Actions → New repository secret」中新建：

| Secret | 值 |
|---|---|
| `MACOS_SIGNING_P12` | `.secrets/macos-signing/release-signing.p12.base64` 的全部内容 |
| `MACOS_SIGNING_P12_PASSWORD` | `.secrets/macos-signing/p12-password.txt` 的全部内容 |

- `assets/macos/release-signing.pem` 是公开证书，提交到仓库；它是发布签名身份的唯一依据。
- `.secrets/` 已被 git 忽略，其中的 `.p12` 与密码是私钥，需另行备份。丢失或更换证书会使所有 macOS 用户的授权再次失效。

### CI 校验

`release-desktop.yml` 的 macOS 任务：

- Secrets 缺失，或 `.p12` 中证书指纹与 `assets/macos/release-signing.pem` 不一致时，发布失败；
- 构建后执行 `codesign --verify --deep --strict`，并要求 DR 绑定 `com.airslate.pcserver` 与该证书指纹、不含 `cdhash`。

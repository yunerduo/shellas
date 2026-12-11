# 客户端发版手册

[返回 README](../README.zh-CN.md)

这份手册写给接手发版的人：怎么把 ShellAs 桌面客户端从「改完代码」发到「用户能升级」。后端与官网（`shellas.agree.host`）的发布在服务端仓库的 `docs/release-ops-manual.zh.md`，两者用同一个发布后台，但入口不同，不要混在一次操作里做。

## 0. 一页流程

1. 改 `Cargo.toml` 的 `version`，同步 `Cargo.lock`。
2. 在 `CHANGELOG.zh.md` 和 `CHANGELOG.md` 各写一节 `## [x.y.z]`。
3. 提交、推到 `dev`。
4. GitHub → Actions → `package` → Run workflow，`version` 留空、`publish` 勾上。
5. 等工作流绿。它自己会验签、下载每个包核对 SHA-256，绿了就是发布完成。
6. 打开 `https://shellas.agree.host/download` 和 `/changelog`，确认新版本已经在页面上。

不需要打 tag，不需要本地签名，不需要下载产物再上传。

## 1. 版本准备

改动都在客户端仓库（`e:\CODE\github\shell-rs`，默认分支 `dev`）。

| 改什么 | 怎么改 |
| --- | --- |
| 版本号 | 根 `Cargo.toml` 的 `version`。改完跑一次 `cargo build` 或 `cargo check`，让 `Cargo.lock` 跟着更新（发版提交里这两处一起变）。 |
| 中文更新日志 | `CHANGELOG.zh.md` 顶部加 `## [x.y.z]`。 |
| 英文更新日志 | `CHANGELOG.md` 顶部加同一版本的英文节。 |
| 受信公钥 | 只在换密钥时动，见第 6 节。平时不用管。 |

版本号规则：带 `-` 的是预发布版（如 `0.1.28-beta.1`），不带的是正式版。正式版和预发布版走不同通道，见第 5 节。

提交信息用中文写清做了什么、为什么，不写任务编号。参考现有提交「发布 0.1.27：版本号与更新日志」的写法：一次提交里同时含版本号、`Cargo.lock`、两份日志。

**不要用 workflow 的 `version` 输入改版本号。** 那个输入只替换清单里的版本字符串，二进制里 `env!("CARGO_PKG_VERSION")` 仍是 `Cargo.toml` 的值，装到用户机器上会显示成旧版本，客户端还会反复提示升级。留空即可。

## 2. 触发构建

`.github/workflows/package.yml`，两种触发方式：

| 方式 | 行为 |
| --- | --- |
| Actions → `package` → Run workflow（手动） | 出包；`publish` 勾上才在最后发布 |
| 推 `package-*` 分支 | 只出包，产物在本次运行的 Artifacts 里，不发布 |

手动触发时的三个输入：

- `version`：留空，用 `Cargo.toml` 里的。
- `publish`：勾上才会把产物和签名清单推到发布后台。只想验证能不能编过就留空。
- `severity`：更新分级，可选 `recommended`（默认，仅提示更新）或 `required`（**强制更新，会阻断所有旧版本客户端，不安装无法继续使用**，非必要不要选）。

一次手动构建三个平台全部重编，`macos`、`windows`、`linux` 三个任务并行，各自 `timeout-minutes: 120`。

## 3. CI 到底做了什么

### 3.1 出包

| 任务 | runner | 产物 |
| --- | --- | --- |
| `macos`（aarch64 与 x86_64 各一份） | `macos-15-intel`，交叉编译 | `ShellAs-<版本>-macos-aarch64.app.zip`、`.dmg`，`ShellAs-<版本>-macos-x86_64.app.zip`、`.dmg` |
| `windows` | `windows-2025` | `ShellAs-<版本>-windows-x86_64-setup.exe`、`ShellAs-<版本>-windows-x86_64-portable.zip` |
| `linux` | `ubuntu:20.04` 容器 | `ShellAs-<版本>-linux-x86_64.AppImage` |

几个容易踩的点：

- **macOS 包没有 Developer ID 签名或公证，但构建时做了 ad-hoc 签名。** 本 fork 没有 Apple 开发者证书，`package.yml` 里没有 Developer ID codesign / notarytool / staple。ad-hoc 签名只保证束完整性可被 `codesign --verify` 校验，应用内更新因此不会停在「签名无效」；它不证明发布者身份，也不能消除 Gatekeeper 的未识别开发者提示。用户首次打开要右键 →「打开」，或 `xattr -dr com.apple.quarantine /Applications/ShellAs.app`。下载页已经写了这两条，别在发版说明里承诺「已由 Apple 认证开发者签名」或「已公证」。
- **macOS 在 Intel runner 上交叉编译两个架构。** 不是 GitHub 的 arm64 runner 排不上机器，而是显式这么选的；`lipo -verify_arch` 会兜一层。
- **Windows 便携版 zip 里有四项**：`shellas.exe`、`shellas-cli.exe`、空的 `data\`、`bridge\`（`xshell.exe`、`putty.exe`、`securecrt.exe`、`securenetterm.exe`）。工作流会核对这个清单，多一个少一个都会失败。根上有 `data` 是「便携」的判定依据。
- **Linux 产物在 Ubuntu 20.04 里构建**，glibc 2.31 及以上可用（下载页写的也是 2.31）。

### 3.2 发布（勾了 `publish` 才跑）

`publish` 任务依次：

1. 收三个任务的产物到 `dist/`，逐个核对 7 个固定文件名都在；缺一个直接失败。**不能只发部分平台**，CI 这一层是硬校验。
2. 逐个 `PUT https://shellas.agree.host/pipeline/v1/releases/<版本>/<文件>`，带 `X-Shellas-Sha256` 和 `X-Shellas-Source: github-actions`；遇到 429/500/502 退避重试三次。
3. 从 `CHANGELOG.zh.md` 抽出 `## [<版本>]` 那一节，拼清单（5 个 `assets`、5 个 `installers`、`severity`、`notes`、`notes_url`、`rollout: 1.0`、`minimum_version: null`），用 `MINISIGN_SECRET_KEY` 在 CI 内签名，trusted comment 为 `shellas-manifest <通道> <版本>`。
4. `PUT /pipeline/v1/manifest/<通道>` 上传签名信封。服务端校验通道与版本后立即生效，官网 `/download` 和 `/changelog` 也跟着变。
5. 从公网拉回 `/update/v1/<通道>.json`，用 `src/update/build_info.rs` 里的公钥验签，再逐个下载 5 个资产核对字节数与 SHA-256。

第 5 步就是发布判定。工作流绿了才算发完，不看后台页面是否显示成功。

**先传包、最后传清单**是发布的工作流顺序，别倒过来：清单一旦生效，客户端立刻按里面的地址和摘要去下载，而那时候包必须已经在服务器上。

## 4. 更新日志怎么写

中文是源语言，两份都要写，同一个提交里一起改。

### 4.1 格式

```markdown
## [0.1.28]

### 新功能

- 一句话说清用户能做什么。

### 优化操作体验

- 改了什么操作起来更顺。

### 修复已知缺陷

- 修了什么用户遇到的问题。
```

- 小节名固定用这三类。没有内容就整节不写，不要留空的标题。
- 英文版对应 `### New`、`### Improved`、`### Fixed`。
- 不要写成开发日志：「重构 `SshConnector`」「升级依赖」「修复 clippy 警告」用户看不懂，也不该出现在更新日志里。写用户视角：哪个界面、哪个操作、以前怎样现在怎样。
- 别写内部编号、分支名、提交哈希。
- 版本号标题不要带 `v`，`## [0.1.28]` 即可。工作流按 `## [<版本>]` 精确匹配（`index($0, heading) == 1`），写成 `## [v0.1.28]` 会找不到而当次发布直接失败。

### 4.2 两份分别去哪

| 文件 | 去向 |
| --- | --- |
| `CHANGELOG.zh.md` | 官网 `/changelog`（中文）、客户端的「查看更新内容」（打开的也是官网这一页）、更新对话框里直接渲染的 `notes` |
| `CHANGELOG.md` | 留在仓库里给英文读者和 GitHub 看；**目前 CI 只校验中文那份**，官网更新日志也只有中文页 |

也就是说，只有中文那份漏写会被 CI 拦下；英文漏写不会报错，但会留下一个没有英文说明的版本，之后同步上游或补文档时要回头补。约定是两份都写。

`notes_url` 由工作流拼成 `https://shellas.agree.host/changelog#v<版本>`，锚点靠 `site.rs` 渲染的 `id="v<版本>"` 对上，所以标题里别加别的字符。

### 4.3 发布之后日志还能改

- 后台「更新日志」可以改标题、正文、分级、发布时间，改动立即反映到官网。
- 清单再次推送时，**人工改过的记录不会被覆盖**；同一版本也不会出现两条。
- 发布前想预览：本地把客户端跑起来看到的是线上清单，不是本地草稿；草稿只有在后台「更新日志」里保存后才能看到线上效果。

## 5. 通道与分级

### 通道

| 版本号 | 通道 | 谁收得到 |
| --- | --- | --- |
| `0.1.28` | `stable` | 所有客户端 |
| `0.1.28-beta.1` | `beta` | 只在设置里切到 beta 通道的客户端 |

规则：带 `-` 的只进 beta；正式版同时成为 beta 通道的最新版；beta 客户端也能收 stable 的版本。

`package.yml` 的 `macos`、`windows`、`linux` 三个构建任务会按版本号自动传入 `SHELLAS_UPDATE_CHANNEL: ${{ needs.version.outputs.channel }}`（并把通道写入 `Swatinem/rust-cache` 的缓存键，避免编译期常量复用旧缓存）：带 `-` 的预发布版编出的客户端默认订阅 `beta` 通道，正式版订阅 `stable` 通道。若从未发布过 beta 版本，线上 `/update/v1/beta.json` 在首次发布前会返回 404，首次按 `x.y.z-beta.1` 发布后即生效。

### 分级（`severity`）

`recommended`（建议更新，客户端提示）和 `required`（强制更新，不装不让用）。只有这两个值。

手动触发 `package.yml` 时通过 `severity` 下拉项选择，默认 `recommended`；`publish` 阶段会校验取值合法性并写入清单 `severity` 字段。也可以事后在后台「版本发布」里调整。强制更新会立刻阻断所有旧版本客户端，发布前务必确认清楚。

## 6. 密钥与变量

仓库 Settings → Secrets and variables → Actions：

| 名称 | 类型 | 用途 |
| --- | --- | --- |
| `MINISIGN_SECRET_KEY` | secret | minisign 私钥全文。工作流会补一个换行再写进临时文件 |
| `MINISIGN_PASSWORD` | secret | 私钥口令，同时当 stdin 传给 `minisign -S` |
| `SHELLAS_PIPELINE_TOKEN` | secret | 发布后台的流水线令牌（`Bearer`），没配 publish 任务会直接报错退出 |
| `SHELLAS_PUBLIC_URL` | variable | 可选，默认 `https://shellas.agree.host`；只在测试环境改 |

私钥同时要在离线介质上留一份。**私钥丢了，已经发出去的 ShellAs 就再也收不到更新**——客户端只认 `TRUSTED_KEYS` 里那两把公钥，没有任何救援通道。

公钥写死在 `src/update/build_info.rs`：

- 在用：key id `9A7DE51998612035`，工作流签名用的就是它，第 5 步复核也从这里取公钥，不在工作流里另存。
- 离线备用：key id `F3B9F08DE80AF399`。

换密钥的顺序不能反：先发一个带新公钥的版本（这时新旧公钥都在 `TRUSTED_KEYS` 里），确认用户装上了，再用新私钥签名发布。反过来，老客户端验不过新签名，直接断更。

流水线令牌与后台管理员账号、`SHELLAS_ADMIN_TOKEN` 完全独立，互相不能替代。令牌在服务端没配置时接口返回 404（不是 401），排查时先分清这两种。

## 7. 手工兜底

CI 这条路是常态。下面两种情况才走手工：

- CI 挂了、GitHub Actions 不可用，但急需发一版。
- 需要撤下、补发某个版本，或只发部分平台应急。

工具都在服务端仓库：`shellas-server publish` 命令行，或后台 `/admin` →「版本发布」。用法见服务端仓库 `docs/release-ops-manual.zh.md` 第 10 节，那边也写了私钥放在哪里、清单字段怎么填。手工路径同样要求先传包、最后传清单，且清单里的 `size`/`sha256` 必须和实际文件一致，否则客户端一律按包损坏处理。

手工发完之后，回到本文第 3.2 节第 5 步自己做一次公网复核，别只看后台显示成功。

## 8. 发错了怎么办

客户端只接受比自己新的版本，**没有降级**。所以「回滚」只有两种含义：

1. **阻止更多人升级**：把该通道的清单换回上一版的签名信封（后台「升级记录」→ 对该版本点「撤下」，或重新推送上一版清单）。
2. **修好问题**：发一个版本号更高的补丁版。

已经装上新版的用户回不去，只能在下一版里修。不要删已发布的安装包——还有客户端拿着旧清单来下载。

## 9. 已知的坑

- **tag 不触发任何发布。** 上游遗留的 `.github/workflows/release.yml` 已删除，推送任意 `v*` tag 都不会触发任何发布工作流。本仓库只通过 `.github/workflows/package.yml` 手动触发发版；同步上游时若 `release.yml` 回来，按 `AGENTS.md` 约定保留删除。仓库现有 tag 停在 `v0.1.9`，之后的版本无需打 tag。
- **必须五平台齐全。** `publish` 任务写死了 7 个文件、5 个资产键。想只发 Windows 得走手工 `publish`（它会跳过不存在的包）。
- **清单版本与二进制版本要一致**，见第 1 节最后一段。
- **同一个通道不能并发发两个版本**：后上传的清单会覆盖先生效的。两个人同时点发布，结果取决于谁最后 PUT 成功，中间可能有几秒钟客户端拿到指向另一半产物的清单。
- **官网不需要重新构建。** 下载页和更新日志直接读数据库，清单生效即变。旧文档里「需要重新构建 shellrs.com」的说法是上游 Cloudflare 那条线的，本 fork 不适用。
- **英文更新日志 CI 不校验**，见 4.2。
- **`packaging/make-manifest.sh` 和 `packaging/manifest.example.json` 是上游遗留**：脚本里的下载前缀还是 `dl.shellrs.com`。本 fork 的清单由 CI 用 `jq` 直接拼，改清单格式时以 `package.yml` 和 `src/update/manifest.rs` 为准。
- **macOS 包没有 Developer ID 签名或公证，只有 ad-hoc 签名**，见 3.1。下载页有说明，但用户还是会来问，客服口径提前对齐。
# 发版链路问题单

[返回 README](../README.zh-CN.md)

这份单据登记发版链路上已知的问题，给接手的人派工用。每条都写清现象、证据、影响面、复现方式、可选修法与代价、验收标准，以及现在能不能动。

盘点日期 2026-11-29。线上 `stable` 为 0.1.27，与 `Cargo.toml` 一致。

| 编号 | 问题 | 能否立刻动 | 备注 |
| --- | --- | --- | --- |
| P-1 | 打 tag 会触发上游遗留的 `release.yml` | **已完成** | 已删 `release.yml` 并更新 `AGENTS.md` 与 `docs/release.md` §9（提交 `7f06221`） |
| P-2 | beta 通道实际不可用 | **已修复（待线上终验）** | 已定方案 A：`package.yml` 按任务透传 `SHELLAS_UPDATE_CHANNEL` 并纳入缓存键，待实发一版 `-beta.1` 终验（提交 `7f06221`） |
| P-3 | CI 发不了强制更新（清单没有 `severity`） | **已完成** | 已在 `package.yml` 加 `severity` 选择项并写入清单，更新 `docs/release.md`（提交 `7f06221`） |
| P-4 | CI 硬性要求五平台齐全 | **已定：保持现状** | 选方案 B，要求五平台齐全，不改 `package.yml` 硬校验（提交 `7f06221`） |
| P-5 | 官网首页版本号硬编码，停在 v0.1.21 | **已完成（待站点部署）** | 首页已改用 `latest_stable` 动态填充，空库 200 无过期版本，已补单测并更新运维手册 §8（后端提交 `cd42175`） |
| P-6 | 数据目录路径在两份旧文档里说法不一致 | **已完成** | 后端 README 与运维手册 §4 已统一为 compose 同目录下的 `data` 并保留 `docker inspect` 判据（后端提交 `cd42175`） |
| P-7 | `.pipeline-token` 是否轮换 | 不需要动 | **已定：不轮换** |

动 P-1、P-3、P-5、P-6 之前，先读客户端仓库 `docs/release.md` 与后端仓库 `docs/release-ops-manual.zh.md`：这两份是当前流程的准绳，改完代码要同步改它们，否则下次又会出现文档与实现不一致。

---

## P-1 打 tag 会触发上游遗留的 `release.yml`

**现象。** 仓库里同时存在两个发布工作流。本 fork 用的是 `.github/workflows/package.yml`（手动触发）；另一个 `.github/workflows/release.yml` 是上游的发布线，由推 `v*` tag 触发，往 Cloudflare R2（`dl.shellrs.com`）上传、建 GitHub Release、清 CDN、再调上游官网的部署挂钩。本 fork 没有它要的那批 secrets，跟着做会在构建之后失败，而且一步都不该发生。

**证据。**

- `.github/workflows/release.yml:29-32`：`on: push: tags: ["v*"]`，tag 即触发。
- 同文件 `:20-26` 要的 secrets：`APPLE_*` 六个、`MINISIGN_*`、`R2_ACCOUNT_ID`、`R2_ACCESS_KEY_ID`、`R2_SECRET_ACCESS_KEY`、`R2_BUCKET`、`CF_ZONE_ID`、`CF_API_TOKEN`、`SITE_DEPLOY_HOOK`。
- 同文件 `:316-320`（R2 上传）、`:358`（`gh release create`）、`:372-377`（清 CDN 缓存、读 `dl.shellrs.com` 的 beta 清单）、`:404-405`（调上游官网部署挂钩）。
- 仓库现有 tag 停在 `v0.1.9`，之后的版本都没有打 tag；`package.yml` 完全不看 tag。
- `docs/release.md` 第 9 节已经把这条写成「已知的坑」。

**影响面。** 任何人按「发版就是打 tag」的常规做法操作，都会：跑一个注定失败的工作流；如果哪天误配了 secrets，更糟——会往**上游**的 `dl.shellrs.com` 发布，和本 fork 的清单源（`shellas.agree.host`）分叉，用户收到哪个版本取决于请求打到哪里。此外它还会给本仓库建 GitHub Release、改上游官网，这些都不是我们该碰的。

**复现。** 在本地 `git tag v0.0.0-probe && git push origin v0.0.0-probe`，观察 Actions 里出现一次 `release` 工作流运行，`verify` 能过（版本号与 tag 能对上时），在 macOS 构建或 `publish` 阶段因缺 secrets 失败。复现完删掉 tag（`git push origin :v0.0.0-probe`、`git tag -d v0.0.0-probe`）。

**可选修法与代价。**

| 方案 | 做法 | 代价 |
| --- | --- | --- |
| A（**已定**）| 删除 `.github/workflows/release.yml` | 同步上游时这个文件会回来，`git merge` 会报 `deleted by us` 冲突，每次都要保留删除。需要在 `AGENTS.md` 的同步章节写明这句，否则下一个人可能顺手把它恢复。 |
| B | 保留文件，把 `on:` 改成只允许 `workflow_dispatch` | 文件还在，同步上游不冲突；但里面仍写着 R2 与上游站点，误点「Run workflow」照样能跑，坑没除掉。 |
| C | 保留，加 `if: false` 或改成 `on: []` | 同上，且更难看出意图。 |

**验收标准。**

1. `git push origin <任意 v* tag>` 之后 Actions 里没有任何 `release` 运行。
2. 仓库里不再有指向 `dl.shellrs.com`、`R2_BUCKET`、`SITE_DEPLOY_HOOK` 的工作流。
3. `docs/release.md` 第 9 节改写成「tag 不触发任何发布」，不再描述一个已删掉的文件。
4. `AGENTS.md` 的「与上游的关系与同步」补一句：同步上游后该文件若回来，保留删除。

**能不能立刻动。** **已完成**（提交 `7f06221`）。改动内容：删除 `.github/workflows/release.yml`；在 `AGENTS.md`「与上游的关系与同步」补充同步上游时若该文件回来须保留删除；将 `docs/release.md` 第 9 节改写为「tag 不触发任何发布」。验证方式：确认 `.github/workflows/` 下已无 `release.yml` 且无引用 `dl.shellrs.com` / `R2_BUCKET` / `SITE_DEPLOY_HOOK` 的工作流。

---

## P-2 beta 通道实际不可用

**现象。** 版本号带 `-` 时，CI 会把清单推到 `beta` 通道；但同一份工作流把所有平台都编译成「跟随 stable 更新」。线上 `beta.json` 从来没有发布过，返回 404。等于 beta 通道只有入口、没有实际能力。

**证据。**

- `.github/workflows/package.yml:53`：`SHELLAS_UPDATE_CHANNEL: stable` 是工作流级 `env`，三个构建任务都继承它。
- `src/update/build_info.rs:78-80`：`Channel::of_this_build()` 用 `option_env!("SHELLAS_UPDATE_CHANNEL")` 读**编译期**环境变量，决定这个包订阅哪个通道。
- `src/update/build_info.rs:53-58`、`src/update/build_info.rs:88-90`：通道只有 `stable` 与 `beta`；`CHANGELOG.zh.md` 与 `package.yml:70` 都按「版本号带 `-` 就是 beta」推导。
- 线上实测：`GET https://shellas.agree.host/update/v1/beta.json` → 404；`stable.json` 200，版本 0.1.27。

**影响面。** 按版本号发 `0.1.28-beta.1`，清单会进 beta 通道（服务端不拦），但装上的包自己盯着 stable 清单：beta 用户收不到这个 beta 版本，下次检查更新反而可能被 stable 的旧版本号搞混（客户端只接受比自己新的版本，所以表现是「一直提示已是最新」）。发版人以为灰度发出去了，实际没人收到。

**复现。** 两条独立证据：一是打开 `https://shellas.agree.host/update/v1/beta.json` 看 404；二是发一个 `x.y.z-beta.1`（或直接看 `package.yml:53` 与 `build_info.rs:78-80` 的对应关系），装到机器上后到「设置 › 关于 › 更新渠道」看它是 stable 还是 beta。

**可选修法与代价。**

| 方案 | 做法 | 代价 |
| --- | --- | --- |
| A | 把 `SHELLAS_UPDATE_CHANNEL` 从工作流级 `env` 挪到 `macos` / `windows` / `linux` 三个任务的步骤级环境，值取 `needs.version.outputs.channel` | 改一处工作流，但三个平台的包都得重编验证；`SHELLAS_UPDATE_CHANNEL` 是编译期变量，缓存命中时要确认真的重编了（`Swatinem/rust-cache` 的 key 里不含它，可能需要把 channel 加进 key） |
| B | 发 beta 时手工改 `:53` 那一行为 `beta` | 零改动，但每次发 beta 都要改一行再改回来，忘了就发错；同一提交的构建结果不可复现 |
| C | 明确放弃 beta 通道，版本号不再带 `-`，删掉 beta 相关分支 | 最少维护；以后要灰度得从头做，且 `beta.json` 的 404 要当成预期而不是故障 |

**验收标准（选 A）。**

1. 用 `0.1.28-beta.1` 走一次 `publish`，`GET /update/v1/beta.json` 返回 200 且验签通过，`trusted comment` 为 `shellas-manifest beta 0.1.28-beta.1`。
2. 装上该包后，「设置 › 关于 › 更新渠道」显示 beta。
3. stable 的客户端检查更新拿不到这个 beta；beta 客户端能拿到。
4. 正式版发布后 beta 通道跟着指向最新正式版。

**能不能立刻动。** **已修复（待线上终验，提交 `7f06221`）**。已定方案 A：移除 `.github/workflows/package.yml` 工作流级的 `SHELLAS_UPDATE_CHANNEL: stable`，改为在 `macos`、`windows`、`linux` 三个构建任务的 `env` 中传入 `SHELLAS_UPDATE_CHANNEL: ${{ needs.version.outputs.channel }}`，并把 `needs.version.outputs.channel` 加入三个任务的 `Swatinem/rust-cache` `key`，防止编译期常量命中旧缓存；同步更新 `docs/release.md` 第 5 节。验证方式：YAML 语法校验通过，待下次实发一版 `-beta.1` 做线上端到端终验。

---

## P-3 CI 发不了强制更新（清单里没有 `severity`）

**现象。** CI 组装的清单里没有 `severity` 字段，服务端按缺省值 `recommended` 处理。想发「不装不让用」的强制更新版本，只能事后到后台改，或者走手工 `publish`。

**证据。**

- `.github/workflows/package.yml:389-412`：`jq -n` 拼的对象只有 `schema`、`channel`、`version`、`published_at`、`minimum_version`、`rollout`、`notes`、`notes_url`、`assets`、`installers`，没有 `severity`。
- 服务端缺省：`E:\CODE\shellas_admin\src\admin.rs:295-306` 读不到 `severity` 就按 `recommended`。
- 取值只有两个：`src\release.rs:11-13`（`recommended` / `required`），`src\publish.rs:62-63` 会校验非法值。

**影响面。** 真正的强制更新（安全漏洞、协议不兼容、云端接口不兼容）没法从标准流程发出。走后台补改可行，但会多一步人工，且改完的清单与 CI 那次的不一致，排障时容易对不上；更容易出的事是发版人以为勾了强制、实际用户只是被提示。

**复现。** 用 CI 发一版后 `curl -s https://shellas.agree.host/update/v1/stable.json | jq -r .manifest | jq .severity`，输出 `null`。对比后台发布一版 `required`，输出 `"required"`。

**可选修法与代价。**

| 方案 | 做法 | 代价 |
| --- | --- | --- |
| A（推荐）| `workflow_dispatch` 加一个 `severity` 输入（`choice`：`recommended` / `required`，默认 `recommended`），`jq` 里带上该字段 | 工作流改十行左右；`required` 会立刻拦住所有用户，误勾的代价高，输入项要写清后果 |
| B | 只保留后台改 | 零改动；多一步人工，且 CI 清单与最终清单不一致 |
| C | 不做，强制更新一律走手工 `publish` | 零改动；手工路径要有人会，且私钥得在发布机器上 |

**验收标准（选 A）。**

1. 勾 `required` 发一版，`GET /update/v1/<通道>.json` 的 manifest 里 `"severity":"required"`；装旧版本的机器被阻断，并在界面上看到强制更新。
2. 不勾时仍是 `"severity":"recommended"`（或字段省略），客户端只提示不阻断。
3. 后台「升级记录」里这一条的分级显示为「强制」。

**能不能立刻动。** **已完成**（提交 `7f06221`）。改动内容：在 `.github/workflows/package.yml` 的 `workflow_dispatch.inputs` 新增 `severity`（`type: choice`，`options: [recommended, required]`，`default: recommended`，说明强制更新会阻断旧版本客户端），在 `publish` 任务的 `env` 透传 `SEVERITY`、校验其只能为 `recommended` / `required` 并写入 `jq` 生成的清单 `severity` 字段；同步更新 `docs/release.md` 第 2、3.2、5、7 节。验证方式：YAML 语法校验通过，且在本地用 `jq` 模拟校验了清单输出包含正确的 `severity` 字段（正式端到端验证可在下次测试发布时抽验）。

---

## P-4 CI 硬性要求五平台齐全

**现象。** `publish` 任务要求 7 个固定文件名全部存在、清单里正好 5 个平台键，缺一个就整次失败。任何一个平台的 runner 挂掉，整次发布都发不了；也没法只发 Windows 应急。

**证据。**

- `.github/workflows/package.yml:271-283`：七个文件名逐个 `test -f "dist/$name"`，缺了 `::error::` 并 `exit 1`。
- `.github/workflows/package.yml:483`：`test "$(jq '.assets | length' "$work/manifest.json")" = 5`。
- 客户端与服务端其实都支持缺平台：官网下载页对缺失的 `installers` 键显示「此版本未提供」（`E:\CODE\shellas_admin\src\site.rs:944-952`）。

**影响面。** 发布窗口被拉长：macOS 在 `macos-15-intel` 上交叉编译两个架构，是最容易超时或排不上机器的一环，它失败就意味着 Windows 和 Linux 也发不出去。反过来，如果有人为了「先发 Windows」去手工绕开 CI，又绕到了没有 `severity`、没有验签复核的手工路径上。

**复现。** 手动跑一次 `package`，在 `publish` 前从 Artifacts 里删掉 macOS 的两个文件（或让 macOS 任务失败），`publish` 在 `Collect` 步骤报 `::error::missing ...`。

**可选修法与代价。**

| 方案 | 做法 | 代价 |
| --- | --- | --- |
| A | 允许缺平台：缺失改为 `::warning::`，清单只列存在的键；末步的 5 改成「有几个核几个」 | 改动集中在 `publish` 任务；清单会因批次不同而平台数不同，客户端升级时可能出现「某平台的包不存在」这种情况——客户端按清单取地址，缺失的键不会下载，风险可控但要实测一次 |
| B（保持现状）| 不允许缺平台 | 零改动，清单永远自洽；代价是 runner 抖动时只能整次重跑，应急发布做不到 |

**验收标准（选 A）。**

1. 人为只给 4 个平台跑 `publish`，工作流绿，清单 `assets` 只有 4 个键。
2. 官网下载页缺的那个平台显示「此版本未提供」，其余平台按钮可用。
3. 对应平台的客户端检查更新后，不会因为清单缺自己而报错（应表现为「暂无可用的更新」）。
4. 五个平台齐全时，行为与现在完全一致（仍是 5 个键、5 个都验过）。

**能不能立刻动。** **已定：保持现状（要求五平台齐全）**。选方案 B，保留 `.github/workflows/package.yml` 对 7 个产物与 5 个平台键的硬校验，不做改动；应急单平台发布继续走手工 `publish`。

---

## P-5 官网首页版本号硬编码，停在 v0.1.21

**现象。** 官网首页 hero 区显示 `v0.1.21`，下载页已经是 `0.1.27`。这个数字写死在模板里，不跟发布清单走。

**证据。**

- `E:\CODE\shellas_admin\src\site.rs:690`：`<p class="version">v0.1.21 · Windows x64 · Linux x64</p>`。
- 线上实测（2026-11-29）：`GET https://shellas.agree.host/` 的该行仍是 `v0.1.21`；`GET /download` 显示「当前版本 0.1.27 · 2026-11-28」；`GET /update/v1/stable.json` 的 `version` 为 `0.1.27`。
- 对比：下载页是动态的，读 `stable` 清单（`src/site.rs:901-906`、`src/site.rs:913-942`）。

**影响面。** 首页是对外第一屏，版本号落后六个版本。潜在用户、媒体、渠道会拿它当最新版；也可能被理解成「项目停止更新」。纯展示问题，不影响升级功能。

**复现。** 打开 `https://shellas.agree.host/` 看 hero 区版本行，与 `/download` 对比。

**可选修法与代价。**

| 方案 | 做法 | 代价 |
| --- | --- | --- |
| A（推荐）| 首页也用 `latest_stable(state)` 填版本号，取不到时整行退化成不带版本号的文案 | `site.rs` 小改；要保证模板在无清单时也能渲染（现有 `/download` 已有这个分支可以照抄）；需要一次站点部署 |
| B | 直接删掉版本号这一行 | 最小改动；少一条信息，且「Windows x64 · Linux x64」这半句也一起没了 |
| C | 每次发版手工改这一行 | 零代码改动；已经证明会忘（落后六版），下次还会忘 |

**验收标准。**

1. 首页显示的版本号与 `/download` 的「当前版本」一致。
2. 在没有 `stable` 清单的库上（本地空库 `cargo run`）首页仍 200，且不显示任何过期版本号。
3. `docs/release-ops-manual.zh.md` 第 8 节里「首页版本号是硬编码」这一条改掉或删掉。

**能不能立刻动。** **已完成（后端提交 `cd42175`，待一次站点部署）**。改动内容：`E:\CODE\shellas_admin\src\site.rs` 首页 `home()` 改由 `latest_stable` 动态填充版本号（`v<version> · Windows x64 · Linux x64`），无 `stable` 清单时退化为 `Windows x64 · Linux x64` 且 200 渲染；新增两个单元测试验证有清单与空库场景；同步更新 `docs/release-ops-manual.zh.md` 第 8 节。验证方式：后端 `cargo test`（93 passed）与 `cargo clippy --all-targets -- -D warnings`（0 warnings）通过，待下次站点部署上线后核对线上首页。

---

## P-6 数据目录路径在两份旧文档里说法不一致

**现象。** compose 把 `./data` 挂到容器 `/data`；服务端 README 写的是 `server/data/`（上游单仓时代的相对路径）；旧运维记录里另有 `/opt/shellas/data` 的说法。三处对不上，实际路径取决于 compose 文件所在目录。

**证据。**

- `E:\CODE\shellas_admin\docker-compose.yml:33-34`：`volumes: - ./data:/data`；同文件 `:17` `SHELLAS_DATA_DIR: /data`。
- `E:\CODE\shellas_admin\README.md:108`：「数据都在 `server/data/`，备份时连同 `shellas.db` 一起打包即可。」同文件 `:149` 还有 `server/data/update.key`。
- 本机部署 skill（`~/.trae-cn/skills/shellas-deploy/`，不在仓库）里的备份命令读的是 `/opt/shellas/data/shellas.db`。
- compose 文件在服务器上的位置是 `/opt/1panel/docker/compose/shellas/docker-compose.yml`，按 `./data` 解析应是该目录下的 `data`，与 `/opt/shellas/data` 不是同一路径（除非另有绑定或软链）。
- 新的 `docs/release-ops-manual.zh.md` 第 4 节已改成「以 `docker inspect` 输出为准」。

**影响面。** 备份与回滚是高危操作。按错的路径做在线备份，可能得到一个空文件或「目录不存在」，脚本 `&&` 链断掉时人容易误以为备份成功；迁移机器时照错路径搬数据，会丢账号、同步快照和已发布的安装包。数据库里既有用户账号（含令牌摘要），也有发布清单记录，丢哪一样都得重来。

**复现。** 在服务器上执行：

```bash
docker inspect shellas --format '{{range .Mounts}}{{.Source}} -> {{.Destination}}{{println}}{{end}}'
```

把输出与 `README.md:108`、skill 里的 `/opt/shellas/data` 对比。

**可选修法与代价。**

| 方案 | 做法 | 代价 |
| --- | --- | --- |
| A（推荐）| 文档统一写「compose 同目录下的 `data`」，并保留 `docker inspect` 这条命令作为唯一判据；README 的 `server/` 前缀一并改掉 | 纯文档，零风险；需要同时改 README 与运维手册 |
| B | 文档写死实际绝对路径 | 好读；但部署一旦搬家就再次失真，历史上就是这么失真的 |
| C | 只留命令，不写任何路径 | 不会错；接手人多一步才能知道备份放哪 |

**验收标准。**

1. 后端仓库里不再出现 `server/data/`、`/opt/shellas/data` 这类互相矛盾的写法。
2. 按文档给出的命令，能定位到真实的 `shellas.db` 并成功跑一次 `PRAGMA integrity_check`。
3. `docs/release-ops-manual.zh.md` 第 4 节的措辞与 README 一致。

**能不能立刻动。** **已完成（后端提交 `cd42175`）**。改动内容：清理 `E:\CODE\shellas_admin\README.md` 与 `docs/release-ops-manual.zh.md` 第 4 节中全部 `server/data/`、`/opt/shellas/data` 矛盾写法，统一为「compose 同目录下的 `data`」，并保留 `docker inspect shellas --format '{{range .Mounts}}{{.Source}} -> {{.Destination}}{{println}}{{end}}'` 作为唯一判据。验证方式：全量检索后端 `README.md` 与 `docs/*.md`，`server/data` 与 `/opt/shellas/data` 匹配数为 0。

---

## P-7 `.pipeline-token` 是否轮换

**现象。** 后端仓库根目录有一个 `.pipeline-token` 文件，内容是真实的流水线令牌。

**证据。**

- `E:\CODE\shellas_admin\.pipeline-token` 存在；`.gitignore:13` 已忽略它；`git ls-files` 里没有它，未被提交过。
- 令牌来自服务端 `.env` 的 `SHELLAS_PIPELINE_TOKEN`，与 GitHub secret 同值。

**影响面。** 仅限团队内部：拿到仓库工作副本的人能看到令牌，可以推包和清单。发布后台的鉴权是「令牌对就放行」，没有二次校验。

**决定（已定）。** 不轮换，保留现状。团队内部自用，代价可接受。写在这里是为了让接手的人知道这是有意为之，不是漏掉的待办。

**验收标准。** 无需动作。接手时确认两点即可：`git ls-files | findstr pipeline-token` 无输出；`git status` 里它不出现。将来团队扩大、或工作副本会流到不受控环境时再评估轮换。

---

## 派工建议顺序

1. **P-1**（删 `release.yml` + 改 `AGENTS.md` 一句）：风险最低，且能挡住最危险的一条误操作。
2. **P-6**（文档路径）：纯文档，顺手做。
3. **P-3**（`severity` 输入）：改动小，但需要一版真实发布验证。
4. **P-5**（首页版本号）：需要一次站点部署窗口。
5. **P-2、P-4**：先拍板，再动手。

每条改完后同步更新 `docs/release.md` 与 `docs/release-ops-manual.zh.md` 的对应段落，并在本单据里把该条标记为已完成、写明改动提交与验证方式。
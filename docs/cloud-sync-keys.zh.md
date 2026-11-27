# 云同步密钥改造（客户端）

本文只描述 ShellAs 客户端（本仓库）的改造。**接口字段、表结构、`crypto` 版本、状态机、存量处置与迁移步骤的契约来源是服务端文档**：[`shellas_admin/docs/cloud-sync-keys.zh.md`](../../../shellas_admin/docs/cloud-sync-keys.zh.md)（本机路径 `E:\CODE\shellas_admin\docs\cloud-sync-keys.zh.md`）。两份必须逐条一致；冲突先改服务端文档，再同步本文。

- 状态：设计稿 v2（按独立评审「需改后发」修订），等复核
- 目标版本：引入 DEK 的第一个版本（版本号待定）
- 相关文档：[manual.zh.md](manual.zh.md)、[development.md](development.md)
- 日期：2026-11-27

## 1. 要解决的问题与已定方向

现状（`crypto=1`）：云端文档用「同步密码 + 服务端下发的 `sync_salt`」派生密钥（[cloud_sync.rs](../src/account/cloud_sync.rs#L61-L77)）。后果：

1. 用户除登录密码外还要记一个同步密码；登录成功不代表能解云端文档，[store.rs](../src/account/store.rs#L1488-L1504) 的 `drive_sync` 在缺密码时直接 `return`，一次请求都不发。
2. 没有可用系统钥匙串的机器（典型是 Linux 无 Secret Service）存不住它（[secrets/mod.rs](../src/secrets/mod.rs#L18-L24) 退化成 `NoSecretStore`），每次启动都要重输；用户不知道这是什么密码而取消，同步从未真正开始，界面看起来"同步过了"。

**已定方向**：DEK + 登录密码派生的 KEK + 恢复码。用户只记登录密码，登录成功即解锁。**存量配置解不开或迁不动就丢弃云端旧副本、用本机重建**，不设计迁移兜底，但必须显式提示 + 二次确认，禁止静默删除。

## 2. 密钥体系（与契约第 2 节一致）

```
登录密码 ──Argon2id(dek_salt, 64 MiB, 3 轮)──> KEK(32B)
KEK ──AES-256-GCM(AAD=b"shellas-dek-v2")──> 解开 DEK(32B 随机)
DEK ──AES-256-GCM(AAD=b"shellas-doc-v2:<kind>")──> 加解密云端文档
恢复码 ──Argon2id(recovery_salt)──> 恢复 KEK ──> 解开同一份 DEK
```

- 密文格式 `[12B nonce][密文+16B tag]`，base64url 无填充，**没有版本字节**。
- **禁止嗅探首字节判断新旧**。历史密文没有前缀，1/256 概率会误判。解密路径只能由 `crypto`（文档）与 `dek_version`（账号）决定；标签缺失即视为异常，不猜测。
- 文档 `crypto`：`1` 旧派生、`2` DEK，新写入只有 `2`。

## 3. 改造点与作用域（点名，避免误删）

| 文件 | 改动 |
| --- | --- |
| [cloud_sync.rs](../src/account/cloud_sync.rs) | 新增 `wrap_dek` / `unwrap_dek`、`seal_with_dek` / `open_with_dek`（AAD 带 kind）、`Dek`（`Zeroizing<[u8; 32]>`，不实现 `Debug`）；`derive_key` 保留用于 KEK 与迁移时读 `crypto=1` |
| [store.rs](../src/account/store.rs) | 登录后解锁 DEK 并缓存；**删除** `sync_password` 字段、`NeedsSyncPassword` 事件与处理、`set_sync_password`、`write_sync_password` / `resume_sync_password`、`remember_sync_password`（[model.rs](../src/account/model.rs#L87) 的 profile 字段）、`SecretRef::AccountSyncPassword`（[store.rs](../src/account/store.rs#L1833)、[store.rs](../src/account/store.rs#L1855)、[store.rs](../src/account/store.rs#L717)）。删这个变体前先确认波及面：它在 `crates/shellrs-ssh` 的 `SecretRef` 定义里，移动端 FFI 也按同一账户名做了镜像，三处必须一起改，否则编译断或移动端同步失效；`sync_one` 按 `crypto` 分派；改密码重封；新增一次性迁移与恢复码流程 |
| [service.rs](../src/account/service.rs) | `sync_key` 结构（见契约 4.1，`recovery` 为对象或 `null`）；注册/登录/刷新/`me` 解析；改密码与重置携带；`PUT /me/sync-key` 三模式（`create` / `rewrap` / `rotate_recovery`；`rewrap` 用 `via` 标注是密码还是恢复码解出的 DEK，`rewrap` 与 `rotate_recovery` 需当前密码）；`POST /me/sync-state`（上报 `needs_rewrap`）；`DELETE /sync/documents?crypto=1`（批量清理，带 `confirm`）；文档上传带 `X-Doc-Crypto`、下载读该响应头、409 `latest.crypto`、列表 `crypto` 必需 |
| [model.rs](../src/account/model.rs) | profile 存 `sync_key` 摘要（是否设置、`set_at`、是否有恢复码、最后一次见到的文档版本）；`account.json` 向前兼容，缺字段按未设置 |
| [settings_page.rs](../src/account/settings_page.rs) | 删除「同步密码」「记住同步密码」控件（[settings_page.rs](../src/account/settings_page.rs#L264-L267)）与 `set_remember_sync_password` 的调用；改为状态展示与「生成恢复码」「用恢复码恢复」「丢弃并重建」入口 |
| [secrets/](../src/secrets) | DEK 缓存走系统钥匙串，**按账号隔离**：使用独立键空间（如 `shellas-dek:<account_id>`），**不复用** `SecretRef`（它是按 `user@host:port` / 路径归类的，语义不同）；钥匙串不可用时只留内存。**不做内核密钥环回退**（仓库无 keyutils 实现，若要做单独立项） |
| [crates/shellrs-mobile](../crates/shellrs-mobile) | 若手机端做云同步，必须同步实现解锁与 `crypto=2` 解密；本轮不改则需在移动端入口显式禁用云同步 |

**不要动**：自定义同步的设备同步口令 `settings.sync.password`（[settings](../src/settings) 下的同步服务密码）与 SSH 凭据相关的任何 `SecretRef`。它们和账号云同步是两套东西。

### 3.1 DEK 生命周期

1. 登录/刷新成功且响应带 `sync_key` 对象 → 用本次输入的密码解 DEK → 缓存。
2. 缓存优先钥匙串（按账号），否则内存，本次运行有效。
3. 启动时已有会话令牌但没有密码 → 从钥匙串取 DEK；取不到**不弹密码框**，同步入口显示"重新登录一次以解锁云端配置"。
4. DEK 不落日志、不进错误信息、不实现 `Debug`；退出清零。

## 4. 登录、注册、改密码、重置、恢复码

**注册**：客户端生成 DEK → 密码派生 KEK 封装 → 随注册请求提交 `sync_key`（含恢复码封装）→ 成功即已解锁。恢复码是**硬前置**：注册完成页一次性展示（含校验位，见 4.1），要求用户勾选"我已保存"。

**登录**：响应带 `sync_key` 对象 → 解 DEK → 缓存 → 触发一次启动同步。只输这一次密码。

**改密码**：旧密码解 DEK → 新密码重封 → `PUT /me/password` 同时提交 `new_password` 与 `sync_key`。请求里的 `recovery` 必须**缺省或原样保留**（服务端逐字节比对，不同即 `409 recovery_immutable`）；改恢复码是单独动作，不随改密码发生。**成功后签出并重新登录**（服务端会作废全部会话，沿用现有行为），不在本地假装会话仍有效；`sync_stale` 随之废弃（不再有"待同步"标记，同步状态由最后一次成功时间表达）。

**自助重置**：`POST /auth/password/reset`。若本地有 DEK → 带新密码封装的 `sync_key` 保留数据（`recovery` 缺省或原样，不得改写）；若本地没有 DEK → 必须先引导用恢复码解出 DEK 再重置，若用户仍要继续，则按"清除"处理并带 `confirm_clear=true`（服务端会二次校验）。**不得在没有 DEK 时静默清空云端。**

**恢复码**：输入归一化（转大写、去空格与连字符、`O→0`、`I→1`）→ 派生恢复 KEK → 解 DEK → 缓存。生成后服务端只存封装，客户端不保存明文，只提示"仅在生成时可见一次"。**轮换恢复码是唯一允许改写服务端 `recovery_*` 的动作**：`PUT /me/sync-key` `mode=rotate_recovery`，需用户重新输入当前登录密码（服务端复核）；其余任何路径（普通同步、改密码、重置保留、`rewrap`）都不得改动它，服务端会逐字节比对并在不一致时拒绝。

### 4.1 恢复码规格

- 24 个 Crockford base32 字符，分 6 组 4 位；末位为校验位（模 97 或 CRC8 截断），输入错误时即时提示而不是等解密失败。
- 有效熵：24 字符中末位为校验位，**有效 23 字符 ≈ 115 bit**（不低于此值）；不允许用户自定义。
- 与登录密码一样用 Argon2id（独立 `recovery_salt`）。
- 尝试限次由**客户端**做（连续失败 5 次锁定 5 分钟后重试，跨重启计数），因为恢复码比对发生在本机、服务端看不到尝试次数；服务端的限流只用于接口滥用。

## 5. 状态机（客户端视角）

解析 `sync_key` 必须区分三种情况，不得用"字段缺失 = 服务器不支持"：

| 原始值 | 含义 | 行为 |
| --- | --- | --- |
| `null` | 支持但未设置 | 引导生成 DEK（恢复码硬前置） |
| 对象 | 已设置 | 用密码/钥匙串/恢复码解 DEK |
| **缺失**（键不存在） | 老服务端 | 维持 `crypto=1` 老路径，界面说明"服务器尚未开启新同步密钥"，不报错 |

实现上按 `Option<Option<SyncKey>>` 或原始 `serde_json::Value` 解析，不能直接 `Option<T>`（会把"缺失"和 `null` 混为一谈）。

| 状态 | 判定 | 客户端行为 |
| --- | --- | --- |
| 未设置 | `sync_key=null` | 引导生成 DEK + 恢复码 |
| 已解锁 | DEK 在内存/钥匙串 | 正常同步，写 `crypto=2` |
| 已设置未解锁 | 有对象但本地无 DEK | 同步入口置灰，提示"重新登录一次以解锁"，不弹陌生密码框 |
| 迁移窗口 | 存在 `crypto=1` 文档且已设置 DEK | 提供一次性迁移入口；`dek_version=1` 后不再写 `crypto=1` |
| 封装失配 | 对象存在但当前密码解不开 | 上报 `dek_state='needs_rewrap'` 并标红，给"用恢复码恢复"入口；期间**本机停止上传 `crypto=2` 文档**。拦截只放客户端，服务端不会因该状态拒绝写入（避免误伤换回健康设备后仍被拒） |
| 数据已清除 | 登录响应 `sync_key=null` 且云端文档为空 | 提示已清除，重新生成后从本机上传 |

### 5.1 封装失配的恢复步骤

触发：`sync_key` 是对象，但用当前登录密码解不开（换机、忘记密码后重置、两台设备并发迁移落败且密码已改）。

1. 立刻停止任何 `crypto=2` 上传（不允许覆盖别人能解的版本），置同步入口为"需要恢复"。
2. `POST /me/sync-state` 上报 `needs_rewrap`，让管理台标红。
3. 界面给出两个动作：**用恢复码恢复**（输入归一化后的恢复码 → 解出 DEK → **要求再输入当前登录密码** → `PUT /me/sync-key` `mode=rewrap` `via=recovery` 重新封装（服务端复核密码，防只凭令牌操作）→ 上报 `state=""` → 恢复同步）；**丢弃并重建**（走第 6 节丢弃流程，需二次确认）。
4. 两个动作都不做时，账号保持只读：只能看到云端版本号与时间，不能读写文档。

## 6. 存量处置（用户决定：解不开就丢弃）

1. 检测到 `crypto=1` 文档 → 提示「需要输入一次旧的同步密码来升级；如果已经忘记，将丢弃云端旧配置并用本机重建」。
2. 迁移需要**两个密码**：旧同步密码（解 `crypto=1`）+ 登录密码（封装新 DEK），缺一不可。
3. 顺序不可颠倒：先 `PUT /me/sync-key` `mode=create` 抢到密钥，成功后才上传 `crypto=2` 文档。**禁止先传文档再申请密钥**（409 会留下本机解不开的文档）。
4. 以下任一情况判定"迁不动"，进入丢弃流程：没有旧同步密码、密码不对、任一份文档解不开、`create` 冲突且恢复失败。
5. 丢弃流程：说明"会删除云端旧配置，其他设备上的旧配置也会失效"→ 勾选确认 → 二次确认 → 调 `DELETE /sync/documents?crypto=1` 带 `confirm`（服务端写 `sync_cleared` 审计）→ 用本机数据以 `crypto=2` 重建上传（若账号尚未设置密钥，`dek_version=0`，先 `mode=create` 建立 DEK，否则写不了 `crypto=2`）。**禁止静默删除。**
6. 迁移成功后清理作废的 v1 历史版本（`DELETE`），只留最新 v2。

**并发**：两台设备同时迁移，`create` 冲突的一方收到 409 与赢家的 `sync_key`；落败方丢弃本地 DEK，用登录密码解开赢家的封装继续上传；解不开则进入 `needs_rewrap` 并提示恢复码。落败方不得重试 `create`、不得覆盖赢家封装。

**回退识别**：本地记录最后一次见到的文档 `version`（随 `account.json`），若服务端返回的更小，视为异常（可能有人回滚了服务端或被重置），提示"云端版本比本机记录旧"并要求确认，不静默覆盖。

## 7. 迁移入口必须在同步失败时出现

待定项 4 的结论是"引导可稍后"，因此除账号页常驻入口外，**同步失败/未解锁/失配时**，同步状态区必须直接给出对应动作（迁移 / 重新登录解锁 / 恢复码 / 丢弃重建），不能只显示一句"同步失败"。

## 8. 兼容与回滚

- `dek_version=1` 后客户端**不再写** `crypto=1`；服务端也会拒绝（409），客户端不得重试。
- 删除 `sync_salt` 的依赖：仅迁移窗口内用于解 `crypto=1`，其余路径不读。
- 客户端回退到旧版本后，已迁移账号的 `crypto=2` 文档不可读（旧版本无 DEK，服务端也没有），必须提示升级，**不允许显示"云端为空"**。
- 更隐蔽的一条：回退后的老客户端会继续用"旧同步密码 + `sync_salt`"写 `crypto=1`，以 `version+1` 顶掉最新版本（版本链只有一条），`crypto=2` 的最新文档被弃用，其他已迁移设备看到旧体系内容——数据分叉且回不去。因此回退必须与服务端处置配套：`sync_enabled` 是 v16 新列，回滚后的旧代码不读，**不能用它**；要用旧代码认识的 `users.disabled=1` 停用这批账号（代价是作废会话、用户需重新登录），或在上游摘掉上传路由；否则就明确接受分叉并公告。
- 不做 v1/v2 双份文档并行写入。

## 9. 已定事项（原四项待定的结论）

| 原待定 | 结论 | 客户端影响 |
| --- | --- | --- |
| 1 密钥方案 | A（DEK + 登录密码 + 恢复码） | 实现本文；`B`（DEK 不上传）与 `C`（服务端托管）不做 |
| 2 重置默认动作 | 默认清除，前提是"无本地 DEK 时先走恢复码"已实现 | 见第 4 节自助重置 |
| 3 恢复码 | 硬前置，不再是待定 | 注册与设置页必须有生成/展示/确认已保存；恢复入口常驻 |
| 4 迁移时机 | 引导可稍后 + 两条硬约束 | 见第 6、7 节；`dek_version=1` 后拒绝 `crypto=1` 写入由服务端强制 |

威胁模型补充（与服务端文档 1.1 一致）：服务端持有 `dek_ciphertext` 等于给攻击者一个**离线爆破登录密码**的 oracle，不受登录限流约束；因此客户端在注册与改密码时对弱口令提示，恢复码不作为日常登录手段。

## 10. 前置依赖与里程碑

**依赖结论：服务端先落地，客户端后切换。** 客户端在不支持 `sync_key` 的服务端上只能维持 `crypto=1`，M2 联调必须等服务端 M1 部署。里程碑编号与服务端文档对齐，M1/M4（服务端存储、管理台）不在本文范围。

**硬约束：M2 与 M3 必须同一版本发布。** M2 会删掉旧同步密码入口，而读 `crypto=1`、迁移、丢弃重建都在 M3；如果 M2 单独发出去，存量用户的云同步会全断。若因故必须拆开发布，M2 必须保留一次性旧同步密码入口，直到 M3 上线。

| 里程碑 | 内容 | 前置 | 验收标准 |
| --- | --- | --- | --- |
| M0 契约冻结 | 两份文档复核通过 | 无 | `sync_key` 形状、`crypto` 编号、状态机（含 `needs_rewrap`）、迁移顺序、里程碑编号逐条一致 |
| M2 v2 与登录解锁 | 新账号走 DEK；登录即解锁；删除旧同步密码路径。**与 M3 同版本发布**（否则保留旧同步密码入口） | 服务端 M1 部署 | ①新账号两设备互同步只输登录密码；②`crypto=2` 读回一致；③无密码时进程内无可用 DEK；④钥匙串按账号隔离不串号；⑤`sync_key` 缺失/null/对象三种情况处理正确；⑥单独安装 M2 时存量账号仍能读 `crypto=1` |
| M3 存量处置与恢复码 | 一次性迁移；失败丢弃重建 + 二次确认；恢复码；失配上报 | M2，**同版本发布** | ①迁移成功无残留 v1；②忘记旧同步密码时出现丢弃确认，确认后云端 v1 被删、本机重建成功；③并发迁移落败方用赢家 DEK 且不重复上传；④恢复码能解出 DEK；⑤失配时本机停止上传并给出恢复入口 |
| M5 双读期收尾 | 不再读 `sync_salt`、不再支持 `crypto=1` | M3 上线一个版本周期 | ①代码无 `sync_salt` 读取路径；②旧文档按计划已重封或丢弃；③回退方案已包含"服务端禁用同步"或明确接受分叉 |

## 11. 测试要点

- 单元：KEK 封装/解封装往返；AAD 错配必须失败；恢复码封装与登录密码封装解出同一 DEK；`crypto` 分派（1/2）；**不得存在首字节嗅探**（构造首字节恰好等于"版本"的密文，断言仍按标签解密）。
- 集成（注入式，沿用 `Workspace::new_with_services` 与假服务）：新账号注册即解锁；登录只输一次密码；钥匙串不可用时的降级；`sync_key` 缺失时维持老路径；`needs_rewrap` 停止上传。
- 存量：构造 `crypto=1` 文档的三种结局——迁移成功、密码错误、用户放弃（丢弃重建），断言丢弃路径必经二次确认且不静默删。
- 回归：`cargo clippy --all-targets -- -D warnings`、`cargo fmt --check`、`cargo test --lib`、`cargo test --test ui`；移动端若改动需 `scripts/build-android.sh` / `build-ios.sh` 通过。
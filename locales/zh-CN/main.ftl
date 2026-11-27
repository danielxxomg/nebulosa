# NebulosaBot — 简体中文 (zh-CN)

brand-name = Nebulosa

# 欢迎与告别
greeting-welcome-title = ✨ 检测到新轨道信号：{ $user }
greeting-welcome-body = 欢迎来到 **{ $guild }**。你的星标已在星群中点亮。
greeting-welcome-cta = 欢迎浏览各频道，需要帮助时可随时前往工单支持。
greeting-goodbye-title = 🌌 信号离轨：{ $user }
greeting-goodbye-body = **{ $user }** 已离开 **{ $guild }** 轨道，祝星际旅途顺利。

# 配置与诊断
setup-title = ⚙️ Nebulosa 控制中心
setup-saved = 已为 **{ $guild }** 保存本地配置并加入云端同步队列。
setup-locale-updated = 服务器语言已更新为 **{ $locale }**。
doctor-title = 🩺 Nebulosa 遥测与诊断
doctor-all-ok = Nebulosa 所有核心系统均已在线并校准完成。
doctor-issues-found = 启动前发现 **{ $count }** 项需要注意的诊断提示。

# 管理与处罚
mod-warn-applied = 🛡️ 已为 **{ $user }** 记录第 #{ $count } 次警告。原因：{ $reason }。
mod-unwarn-applied = ✅ 已撤销 **{ $user }** 最近一条有效警告。当前有效警告数：{ $count }。
mod-mute-applied = 🛡️ 已将 **{ $user }** 禁言 **{ $duration }**。原因：{ $reason }。
mod-unmute-applied = ✅ 已解除 **{ $user }** 的禁言并同步更新记录。
mod-kick-applied = 🛡️ 已将 **{ $user }** 移出服务器。原因：{ $reason }。
mod-ban-applied = 🛡️ 已封禁 **{ $user }**。原因：{ $reason }。
mod-tempban-applied = 🛡️ 已临时封禁 **{ $user }**，时长 **{ $duration }**。原因：{ $reason }。
mod-unban-applied = ✅ 已解除用户 **{ $user }** 的封禁。
mod-escalation-notice = ⚠️ 已触发警告阈值（{ $count } 次）：自动执行 **{ $action }**。
mod-target-blocked = ❌ 无法对 **{ $user }** 执行管理操作：{ $reason }。请检查角色层级或确认目标并非机器人。

# 工单系统
ticket-panel-title = 🎫 星际服务台
ticket-panel-desc = 请在下方选择分类，与管理团队开启私密工单频道。
ticket-opened = 🎫 已在 **{ $category }** 创建工单 **#{ $ticket }**，请清晰描述你的问题。
ticket-claimed = 🛡️ 工单 **#{ $ticket }** 已由 **{ $user }** 接单处理。
ticket-transferred = 🔄 工单 **#{ $ticket }** 已转交至 **{ $user }**。
ticket-unclaimed = 🔓 工单 **#{ $ticket }** 已取消接单并回到待处理队列。
ticket-closed = ✅ 工单 **#{ $ticket }** 已关闭并归档，请查收附带的聊天记录。
ticket-reopened = 🔓 工单 **#{ $ticket }** 已被 **{ $user }** 重新开启。
ticket-subticket-created = 🧵 已在父工单 **#{ $parent }** 下创建子工单 **#{ $ticket }**。
ticket-note-added = 📝 已在工单 **#{ $ticket }** 中保存内部备注。
ticket-note-deleted = 🗑️ 已从工单 **#{ $ticket }** 删除内部备注。
ticket-inactive-warn = ⚠️ 该工单已连续 **36 小时** 无新消息。若 12 小时内仍无回复将自动关闭。
ticket-inactive-close = ⌛ 因连续 **48 小时** 无活动，工单 **#{ $ticket }** 已自动关闭。
ticket-timer-scheduled = ⏱️ 已预约在 **{ $duration }** 后自动关闭此工单。
ticket-timer-cancelled = 🛑 已取消工单 **#{ $ticket }** 的定时关闭。

# 经济与等级
economy-daily-claimed = 🪙 每日签到成功：获得 **{ $coins } 金币**（连续 **{ $streak }** 天，+{ $bonus }%）。当前余额：**{ $balance }**。
economy-daily-cooldown = ⏳ 每日能量核心仍在充能中，请在 **{ $duration }** 后再来领取。
economy-balance = 🪙 **{ $user }** 拥有 **{ $coins } 金币** · 等级 **{ $level }**（{ $xp } XP）。
economy-rank-card = 🚀 **{ $user }** 当前排名 **#{ $rank }** · 等级 **{ $level }** · **{ $xp } XP** · **{ $coins } 金币**。
economy-rank-unranked = 🌌 **{ $user }** 尚未在此服务器获得任何经验值，发送消息即可进入排行榜。
economy-leaderboard-title = 🏆 星系排行榜（{ $sort }）· 第 { $page } 页
economy-level-up = ✨ **{ $user }** 升级到了第 **{ $level }** 级！

# 趣味指令 (/banana)
banana-normal = 🍌 **{ $user }** 召唤出了一根 **{ $length } cm** 的星际香蕉！
banana-dorada = 🌟 1% 宇宙奇迹！**{ $user }** 解锁了传说级 **{ $length } cm** **黄金香蕉**！

# 错误提示
error-permission-denied = ❌ 缺少 **{ $permission }** 权限。请联系管理员在 `/setup` 中配置对应角色。
error-invalid-input = ⚠️ 参数无效：{ $reason }。请修改后重试。
error-not-configured = ⚠️ **{ $guild }** 尚未完成此模块配置，请先运行 `/setup` 启用。
error-internal = ❌ 发生意外的内部错误。若问题持续，请运行 `nebulosa doctor` 并检查日志。
error-guild-only = ⚠️ 此指令仅可在 Discord 服务器中使用。
error-stale-component = ⚠️ 此交互面板已过期，请让管理员使用 `/setup` 重新生成。

# /setup 控制中心
setup-subtitle = 为 **{ $guild }** 配置语言、权限策略、角色与核心模块。
setup-policy-updated = 配置权限策略已更新为 **{ $policy }**。
setup-no-changes = 当前展示实时配置。可通过参数或下方控件修改设置。
setup-btn-refresh = 刷新
setup-btn-toggle-policy = 切换策略
setup-btn-doctor = 运行诊断
setup-btn-help = 帮助指南
setup-select-locale-placeholder = 选择服务器语言...
setup-policy-admin-manage = 管理员或管理服务器权限
setup-policy-strict-admin = 仅限管理员
setup-field-locale = 语言
setup-field-policy = 配置策略
setup-field-mod-role = 版主角色
setup-field-audit-channel = 审计频道
setup-field-welcome = 欢迎模块
setup-field-goodbye = 告别模块
setup-field-xp = 经验与等级
setup-field-tickets = 工单保留天数
setup-field-daily = 每日基础奖励
setup-status-enabled = 已启用
setup-status-disabled = 已禁用
setup-status-unset = 未配置
setup-preflight-ok = ✅ 机器人权限：全部 9 项所需权限均已就绪。
setup-preflight-warn = ⚠️ 机器人权限：缺少 **{ $count }** 项权限：{ $missing }。

# /doctor 实时诊断
doctor-subtitle = 服务器实时遥测、存储状态、渲染引擎与机器人权限预检。
doctor-field-locale = 当前语言
doctor-field-db = 存储后端
doctor-field-renderer = 渲染引擎
doctor-field-modules = 服务器模块
doctor-field-permissions = 机器人权限预检
doctor-renderer-webp = 动态 WebP（支持静态 PNG 回退）
doctor-renderer-png = 静态 PNG 回退模式
doctor-perms-all-ok = ✅ 全部 9 项所需权限已就绪。
doctor-perms-missing = ⚠️ 缺少 **{ $count }** 项权限：{ $missing }

# /info 卡片
info-server-title = 🌌 服务器概览 · { $guild }
info-user-title = ✨ 成员档案 · { $user }
info-bot-title = 🚀 Nebulosa 运行遥测
info-field-id = ID
info-field-owner = 所有者
info-field-members = 成员数
info-field-locale = 机器人语言
info-field-boosts = 助力等级
info-field-roles = 角色数
info-field-channels = 频道数
info-field-joined = 加入时间
info-field-created = 账号创建
info-field-account-type = 账号类型
info-field-highest-role = 最高角色
info-field-bot-tag = 机器人身份
info-field-shards = 网关分片
info-field-guilds = 已缓存服务器
info-field-storage = 双数据库引擎
info-field-renderer = 卡片引擎
info-field-commands = 斜杠指令数
info-yes = 是
info-no = 否

# /help 帮助指南
help-title = ✨ Nebulosa 指令矩阵
help-subtitle = 浏览当前可用的核心指令与即将推出的功能模块。
help-active-badge = 已上线
help-upcoming-badge = 即将推出
help-usage-label = 用法
help-aliases-label = 别名
help-module-label = 所属模块
help-unknown-command = ⚠️ 未找到与 `{ $command }` 匹配的指令。请在下方选择模块或使用 `/help` 自动补全。
help-footer-tip = 提示：`/help command:` 支持 `es`、`en`、`ja`、`zh-CN` 多语言自动补全。
help-select-placeholder = 选择要查看的模块或指令...
help-btn-overview = 全部模块
help-module-core = 核心功能
help-module-config = 配置管理
help-module-greeting = 欢迎与告别
help-module-mod = 管理处罚
help-module-ticket = 工单系统
help-module-economy = 经济与经验
help-module-fun = 趣味指令

# 欢迎与预览
greeting-config-saved = 已更新 **{ $guild }** 的欢迎与告别配置。
greeting-preview-sent = 已通过实时渲染管线生成欢迎卡片预览。
greeting-disabled = 此服务器尚未启用 { $kind } 消息。

# 扩展管理
mod-lock-applied = 🔒 { $moderator } 已锁定频道 { $channel }（{ $reason }）。
mod-unlock-applied = 🔓 { $moderator } 已解锁频道 { $channel }（{ $reason }）。
mod-logs-title = 🛡️ 管理处罚记录 · { $user }（{ $count }）
mod-logs-empty = 暂未找到 { $user } 的处罚记录。
mod-no-active-sanction = 未找到 { $user } 当前生效的 { $action } 记录。

# 扩展工单
ticket-category-saved = 🎫 工单分类 **{ $category }** 已保存。
ticket-category-deleted = 工单分类 **{ $category }** 已删除。
ticket-category-not-found = 未找到工单分类 **{ $category }**。
ticket-duplicate-active = 你在 **{ $category }** 已有进行中的工单（#{ $ticket }）。
ticket-list-title = 🎫 工单总览（{ $count }）
ticket-list-empty = 没有符合条件的工单。
ticket-notes-title = 📝 内部备注 · #{ $ticket }（{ $count }）
ticket-notes-empty = 工单 #{ $ticket } 暂无内部备注。
ticket-transcript-dm = 📦 已附上 **{ $guild }** 工单 #{ $ticket } 的压缩聊天记录档案。
ticket-btn-claim = 接单处理
ticket-btn-unclaim = 取消认领
ticket-btn-close = 关闭工单
ticket-btn-reopen = 重新开启
ticket-btn-transcript = 导出记录

# 趣味与审计
fun-dice-rolled = 🎲 投掷 d{ $sides } 结果 -> **{ $result }**
fun-8ball-answer = 🎱 宇宙占卜球回答：**{ $answer }**
audit-log-title = 📋 审计事件 · { $action }

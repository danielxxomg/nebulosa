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

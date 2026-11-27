# NebulosaBot — English (en)

brand-name = Nebulosa

# Greetings & farewells
greeting-welcome-title = ✨ New orbit detected: { $user }
greeting-welcome-body = Welcome to **{ $guild }**. Your signal now shines across the constellation.
greeting-welcome-cta = Explore the channels and reach out to support whenever you need help.
greeting-goodbye-title = 🌌 Departing signal: { $user }
greeting-goodbye-body = **{ $user }** has left **{ $guild }** orbit. Safe stellar travels.

# Setup & diagnostics
setup-title = ⚙️ Nebulosa Control Center
setup-saved = Configuration saved for **{ $guild }** locally and queued for cloud sync.
setup-locale-updated = Server locale updated to **{ $locale }**.
doctor-title = 🩺 Nebulosa Telemetry & Diagnostics
doctor-all-ok = All Nebulosa subsystems are online and calibrated.
doctor-issues-found = Found **{ $count }** diagnostic observations requiring attention before launch.

# Moderation
mod-warn-applied = 🛡️ Warning #{ $count } recorded for **{ $user }**. Reason: { $reason }.
mod-unwarn-applied = ✅ Latest active warning cleared for **{ $user }**. Active warnings: { $count }.
mod-mute-applied = 🛡️ **{ $user }** muted for **{ $duration }**. Reason: { $reason }.
mod-unmute-applied = ✅ Timeout lifted for **{ $user }** and infraction record updated.
mod-kick-applied = 🛡️ **{ $user }** kicked from the server. Reason: { $reason }.
mod-ban-applied = 🛡️ **{ $user }** banned from the server. Reason: { $reason }.
mod-tempban-applied = 🛡️ **{ $user }** temporarily banned for **{ $duration }**. Reason: { $reason }.
mod-unban-applied = ✅ Ban revoked for user **{ $user }**.
mod-escalation-notice = ⚠️ Warning threshold reached ({ $count }): automatic **{ $action }** applied.
mod-target-blocked = ❌ Cannot moderate **{ $user }**: { $reason }. Check role hierarchy or verify target is not a bot.

# Tickets
ticket-panel-title = 🎫 Stellar Help Desk
ticket-panel-desc = Pick a category below to open a private channel with the staff team.
ticket-opened = 🎫 Ticket **#{ $ticket }** created under **{ $category }**. Please describe your issue clearly.
ticket-claimed = 🛡️ Ticket **#{ $ticket }** claimed by **{ $user }**.
ticket-transferred = 🔄 Ticket **#{ $ticket }** transferred to **{ $user }**.
ticket-unclaimed = 🔓 Ticket **#{ $ticket }** unclaimed and returned to the queue.
ticket-closed = ✅ Ticket **#{ $ticket }** closed and archived. Check your attached transcript.
ticket-reopened = 🔓 Ticket **#{ $ticket }** reopened by **{ $user }**.
ticket-subticket-created = 🧵 Subticket **#{ $ticket }** created under parent ticket **#{ $parent }**.
ticket-note-added = 📝 Internal note saved on ticket **#{ $ticket }**.
ticket-note-deleted = 🗑️ Internal note deleted from ticket **#{ $ticket }**.
ticket-inactive-warn = ⚠️ This ticket has been inactive for **36 hours**. Reply soon or it will close automatically in 12 hours.
ticket-inactive-close = ⌛ Ticket **#{ $ticket }** closed automatically after **48 hours** of inactivity.
ticket-timer-scheduled = ⏱️ Automatic close scheduled in **{ $duration }**.
ticket-timer-cancelled = 🛑 Automatic close cancelled on ticket **#{ $ticket }**.

# Economy & levels
economy-daily-claimed = 🪙 Daily reward claimed: **+{ $coins } coins** (**{ $streak }**-day streak, +{ $bonus }%). Balance: **{ $balance }**.
economy-daily-cooldown = ⏳ Your daily core is still recharging. Come back in **{ $duration }**.
economy-balance = 🪙 **{ $user }** holds **{ $coins } coins**, level **{ $level }** ({ $xp } XP).
economy-rank-card = 🚀 Rank **#{ $rank }** for **{ $user }** · Level **{ $level }** · **{ $xp } XP** · **{ $coins } coins**.
economy-rank-unranked = 🌌 **{ $user }** has no XP recorded in this server yet. Send messages to enter the ranking.
economy-leaderboard-title = 🏆 Galactic Leaderboard ({ $sort }) · Page { $page }
economy-level-up = ✨ **{ $user }** ascended to level **{ $level }**!

# Fun (/banana)
banana-normal = 🍌 **{ $user }** summoned a stellar banana measuring **{ $length } cm**!
banana-dorada = 🌟 1% COSMIC EVENT! **{ $user }** unlocked the legendary **Golden Banana** measuring **{ $length } cm**!

# Actionable errors
error-permission-denied = ❌ Missing **{ $permission }** permission. Ask an administrator to grant an authorized role in `/setup`.
error-invalid-input = ⚠️ Invalid input: { $reason }. Adjust the parameter and try again.
error-not-configured = ⚠️ This module is not configured yet for **{ $guild }**. Run `/setup` to enable it.
error-internal = ❌ An unexpected internal error occurred. Run `nebulosa doctor` and inspect logs if this persists.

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
error-guild-only = ⚠️ This command can only be used inside a Discord server.
error-stale-component = ⚠️ This panel interaction is outdated. Ask an administrator to recreate it via `/setup`.

# Setup Control Center
setup-subtitle = Configure server language, access policy, roles, and core modules for **{ $guild }**.
setup-policy-updated = Setup policy updated to **{ $policy }**.
setup-no-changes = Showing live configuration. Pass options or use the controls below to update.
setup-btn-refresh = Refresh
setup-btn-toggle-policy = Toggle Policy
setup-btn-doctor = Run Doctor
setup-btn-help = Help Guide
setup-select-locale-placeholder = Select server language...
setup-policy-admin-manage = Admin or Manage Server
setup-policy-strict-admin = Strict Admin Only
setup-field-locale = Language
setup-field-policy = Setup Policy
setup-field-mod-role = Moderator Role
setup-field-audit-channel = Audit Channel
setup-field-welcome = Welcome
setup-field-goodbye = Goodbye
setup-field-xp = XP & Levels
setup-field-tickets = Ticket Retention
setup-field-daily = Daily Base Reward
setup-status-enabled = Enabled
setup-status-disabled = Disabled
setup-status-unset = Not set
setup-preflight-ok = ✅ Bot permissions: all 9 required permissions granted.
setup-preflight-warn = ⚠️ Bot permissions: missing **{ $count }** permission(s): { $missing }.

# Live /doctor diagnostics
doctor-subtitle = Live server telemetry, storage status, renderer status, and permission preflight.
doctor-field-locale = Active Locale
doctor-field-db = Storage Backend
doctor-field-renderer = Visual Renderer
doctor-field-modules = Guild Modules
doctor-field-permissions = Bot Permission Preflight
doctor-renderer-webp = Animated WebP (PNG fallback ready)
doctor-renderer-png = Static PNG fallback
doctor-perms-all-ok = ✅ All 9 required permissions are active.
doctor-perms-missing = ⚠️ Missing **{ $count }** permission(s): { $missing }

# /info cards
info-server-title = 🌌 Server Overview · { $guild }
info-user-title = ✨ Member Profile · { $user }
info-bot-title = 🚀 Nebulosa Telemetry
info-field-id = ID
info-field-owner = Owner
info-field-members = Members
info-field-locale = Bot Locale
info-field-boosts = Boosts
info-field-roles = Roles
info-field-channels = Channels
info-field-joined = Joined Server
info-field-created = Account Created
info-field-account-type = Account Type
info-field-highest-role = Highest Role
info-field-bot-tag = Bot Identity
info-field-shards = Gateway Shards
info-field-guilds = Cached Guilds
info-field-storage = Dual-DB Backend
info-field-renderer = Card Engine
info-field-commands = Slash Commands
info-yes = Yes
info-no = No

# /help interactive guide
help-title = ✨ Nebulosa Command Matrix
help-subtitle = Explore active core commands and upcoming vertical modules.
help-active-badge = ACTIVE
help-upcoming-badge = UPCOMING
help-usage-label = Usage
help-aliases-label = Aliases
help-module-label = Module
help-unknown-command = ⚠️ No command matched `{ $command }`. Choose a module below or use `/help` autocomplete.
help-footer-tip = Tip: use `/help command:` autocomplete in `es`, `en`, `ja`, or `zh-CN`.
help-select-placeholder = Inspect a module or command...
help-btn-overview = All Modules
help-module-core = Core
help-module-config = Config
help-module-greeting = Welcome & Goodbye
help-module-mod = Moderation
help-module-ticket = Tickets
help-module-economy = Economy & XP
help-module-fun = Fun

# Greetings & Previews
greeting-config-saved = Greeting configuration updated for **{ $guild }**.
greeting-preview-sent = Preview rendered through the live greeting pipeline.
greeting-disabled = { $kind } greeting messages are disabled in this server.

# Extended Moderation
mod-lock-applied = 🔒 Channel { $channel } locked by { $moderator } ({ $reason }).
mod-unlock-applied = 🔓 Channel { $channel } unlocked by { $moderator } ({ $reason }).
mod-logs-title = 🛡️ Moderation History · { $user } ({ $count })
mod-logs-empty = No moderation infractions recorded for { $user }.
mod-no-active-sanction = No active { $action } found for { $user }.

# Extended Tickets
ticket-category-saved = 🎫 Ticket category **{ $category }** saved.
ticket-category-deleted = Ticket category **{ $category }** removed.
ticket-category-not-found = Ticket category **{ $category }** was not found.
ticket-duplicate-active = You already have an active ticket in **{ $category }** (#{ $ticket }).
ticket-list-title = 🎫 Tickets Overview ({ $count })
ticket-list-empty = No matching tickets found.
ticket-notes-title = 📝 Internal Staff Notes · #{ $ticket } ({ $count })
ticket-notes-empty = No internal notes recorded for ticket #{ $ticket }.
ticket-transcript-dm = 📦 Compressed transcript archive attached for ticket #{ $ticket } in **{ $guild }**.
ticket-btn-claim = Claim
ticket-btn-unclaim = Unclaim
ticket-btn-close = Close
ticket-btn-reopen = Reopen
ticket-btn-transcript = Transcript

# Fun & Audit
fun-dice-rolled = 🎲 Rolled a d{ $sides } -> **{ $result }**
fun-8ball-answer = 🎱 Cosmic 8-Ball says: **{ $answer }**
audit-log-title = 📋 Audit Event · { $action }

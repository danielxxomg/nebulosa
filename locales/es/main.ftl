# NebulosaBot — Español (es)

brand-name = Nebulosa

# Saludos y despedidas
greeting-welcome-title = ✨ Nueva órbita detectada: { $user }
greeting-welcome-body = Te damos la bienvenida a **{ $guild }**. Tu señal ya brilla en la constelación.
greeting-welcome-cta = Explora los canales y pasa por soporte cuando lo necesites.
greeting-goodbye-title = 🌌 Señal en partida: { $user }
greeting-goodbye-body = **{ $user }** ha dejado la órbita de **{ $guild }**. Buen viaje estelar.

# Configuración y diagnóstico
setup-title = ⚙️ Centro de Control Nebulosa
setup-saved = Configuración guardada para **{ $guild }** en el núcleo local y en cola de sincronización.
setup-locale-updated = Idioma del servidor actualizado a **{ $locale }**.
doctor-title = 🩺 Telemetría y Diagnóstico Nebulosa
doctor-all-ok = Todos los sistemas de Nebulosa están en línea y calibrados.
doctor-issues-found = Se detectaron **{ $count }** observaciones que requieren atención antes de despegar.

# Moderación
mod-warn-applied = 🛡️ Advertencia #{ $count } registrada para **{ $user }**. Motivo: { $reason }.
mod-unwarn-applied = ✅ Última advertencia activa retirada a **{ $user }**. Advertencias activas: { $count }.
mod-mute-applied = 🛡️ **{ $user }** silenciado durante **{ $duration }**. Motivo: { $reason }.
mod-unmute-applied = ✅ Silencio retirado a **{ $user }** y estado actualizado en el registro.
mod-kick-applied = 🛡️ **{ $user }** expulsado del servidor. Motivo: { $reason }.
mod-ban-applied = 🛡️ **{ $user }** vetado del servidor. Motivo: { $reason }.
mod-tempban-applied = 🛡️ **{ $user }** vetado temporalmente por **{ $duration }**. Motivo: { $reason }.
mod-unban-applied = ✅ Veto retirado para el usuario **{ $user }**.
mod-escalation-notice = ⚠️ Umbral de advertencias alcanzado ({ $count }): se aplicó la acción automática **{ $action }**.
mod-target-blocked = ❌ No se puede moderar a **{ $user }**: { $reason }. Verifica la jerarquía de roles o que no sea un bot.

# Tickets
ticket-panel-title = 🎫 Mesa de Ayuda Estelar
ticket-panel-desc = Selecciona una categoría para abrir un canal privado con el equipo.
ticket-opened = 🎫 Ticket **#{ $ticket }** creado en **{ $category }**. Describe tu caso con claridad.
ticket-claimed = 🛡️ Ticket **#{ $ticket }** reclamado por **{ $user }**.
ticket-transferred = 🔄 Ticket **#{ $ticket }** transferido a **{ $user }**.
ticket-unclaimed = 🔓 Ticket **#{ $ticket }** liberado y disponible nuevamente en la cola.
ticket-closed = ✅ Ticket **#{ $ticket }** cerrado y archivado. Revisa tu transcripción adjunta.
ticket-reopened = 🔓 Ticket **#{ $ticket }** reabierto por **{ $user }**.
ticket-subticket-created = 🧵 Subticket **#{ $ticket }** creado bajo el ticket padre **#{ $parent }**.
ticket-note-added = 📝 Nota interna guardada en el ticket **#{ $ticket }**.
ticket-note-deleted = 🗑️ Nota interna eliminada del ticket **#{ $ticket }**.
ticket-inactive-warn = ⚠️ Este ticket lleva **36 horas** sin actividad. Responderá o se cerrará automáticamente en 12 horas.
ticket-inactive-close = ⌛ Ticket **#{ $ticket }** cerrado automáticamente tras **48 horas** de inactividad.
ticket-timer-scheduled = ⏱️ Cierre automático programado para dentro de **{ $duration }**.
ticket-timer-cancelled = 🛑 Cierre automático cancelado en el ticket **#{ $ticket }**.

# Economía y niveles
economy-daily-claimed = 🪙 Recompensa diaria reclamada: **+{ $coins } monedas** (racha de **{ $streak }** días, +{ $bonus }%). Balance: **{ $balance }**.
economy-daily-cooldown = ⏳ Tu núcleo diario aún recarga energía. Vuelve en **{ $duration }**.
economy-balance = 🪙 **{ $user }** posee **{ $coins } monedas**, nivel **{ $level }** ({ $xp } XP).
economy-rank-card = 🚀 Rango **#{ $rank }** para **{ $user }** · Nivel **{ $level }** · **{ $xp } XP** · **{ $coins } monedas**.
economy-rank-unranked = 🌌 **{ $user }** aún no tiene XP registrado en este servidor. Envía mensajes para entrar al ranking.
economy-leaderboard-title = 🏆 Clasificación Galáctica ({ $sort }) · Página { $page }
economy-level-up = ✨ ¡**{ $user }** ascendió al nivel **{ $level }**!

# Diversión (/banana)
banana-normal = 🍌 ¡**{ $user }** invocó una banana estelar de **{ $length } cm**!
banana-dorada = 🌟 ¡EVENTO CÓSMICO DEL 1%! **{ $user }** desbloqueó la **Banana Dorada** legendaria de **{ $length } cm**!

# Errores accionables
error-permission-denied = ❌ No cuentas con el permiso **{ $permission }**. Solicita a un administrador que asigne el rol autorizado en `/setup`.
error-invalid-input = ⚠️ Dato inválido: { $reason }. Corrige el parámetro e inténtalo de nuevo.
error-not-configured = ⚠️ Este módulo aún no está configurado en **{ $guild }**. Ejecuta `/setup` para activarlo.
error-internal = ❌ Ocurrió un fallo interno inesperado. Si persiste, ejecuta `nebulosa doctor` y revisa los registros.
error-guild-only = ⚠️ Este comando solo puede usarse dentro de un servidor de Discord.
error-stale-component = ⚠️ Este panel pertenece a una versión anterior. Pide a un administrador recrearlo con `/setup`.

# Centro de Control /setup
setup-subtitle = Configura idioma, política de acceso, roles y módulos principales para **{ $guild }**.
setup-policy-updated = Política de configuración actualizada a **{ $policy }**.
setup-no-changes = Mostrando configuración actual. Pasa opciones o usa los controles de abajo para actualizar.
setup-btn-refresh = Actualizar
setup-btn-toggle-policy = Cambiar política
setup-btn-doctor = Diagnóstico
setup-btn-help = Guía de ayuda
setup-select-locale-placeholder = Selecciona el idioma del servidor...
setup-policy-admin-manage = Administrador o Gestionar Servidor
setup-policy-strict-admin = Solo Administrador estricto
setup-field-locale = Idioma
setup-field-policy = Política de ajuste
setup-field-mod-role = Rol moderador
setup-field-audit-channel = Canal de auditoría
setup-field-welcome = Bienvenida
setup-field-goodbye = Despedida
setup-field-xp = XP y Niveles
setup-field-tickets = Retención de tickets
setup-field-daily = Recompensa diaria base
setup-status-enabled = Activado
setup-status-disabled = Desactivado
setup-status-unset = Sin configurar
setup-preflight-ok = ✅ Permisos del bot: los 9 permisos requeridos están activos.
setup-preflight-warn = ⚠️ Permisos del bot: faltan **{ $count }** permiso(s): { $missing }.

# Diagnóstico en vivo /doctor
doctor-subtitle = Telemetría en vivo del servidor, almacenamiento, motor visual y permisos del bot.
doctor-field-locale = Idioma activo
doctor-field-db = Motor de datos
doctor-field-renderer = Motor visual
doctor-field-modules = Módulos del servidor
doctor-field-permissions = Verificación de permisos del bot
doctor-renderer-webp = WebP animado (con respaldo PNG listo)
doctor-renderer-png = Respaldo PNG estático
doctor-perms-all-ok = ✅ Los 9 permisos requeridos están activos.
doctor-perms-missing = ⚠️ Faltan **{ $count }** permiso(s): { $missing }

# Tarjetas /info
info-server-title = 🌌 Resumen del Servidor · { $guild }
info-user-title = ✨ Perfil de Miembro · { $user }
info-bot-title = 🚀 Telemetría de Nebulosa
info-field-id = ID
info-field-owner = Propietario
info-field-members = Miembros
info-field-locale = Idioma del bot
info-field-boosts = Mejoras
info-field-roles = Roles
info-field-channels = Canales
info-field-joined = Ingreso al servidor
info-field-created = Cuenta creada
info-field-account-type = Tipo de cuenta
info-field-highest-role = Rol más alto
info-field-bot-tag = Identidad del bot
info-field-shards = Shards del Gateway
info-field-guilds = Servidores en caché
info-field-storage = Motor Dual-DB
info-field-renderer = Motor de tarjetas
info-field-commands = Comandos registrados
info-yes = Sí
info-no = No

# Guía interactiva /help
help-title = ✨ Matriz de Comandos Nebulosa
help-subtitle = Explora los comandos activos y los módulos verticales planificados.
help-active-badge = ACTIVO
help-upcoming-badge = PRÓXIMO
help-usage-label = Uso
help-aliases-label = Alias
help-module-label = Módulo
help-unknown-command = ⚠️ No se encontró `{ $command }`. Elige un módulo abajo o usa el autocompletado de `/help`.
help-footer-tip = Consejo: usa el autocompletado de `/help command:` en `es`, `en`, `ja` o `zh-CN`.
help-select-placeholder = Inspecciona un módulo o comando...
help-btn-overview = Todos los módulos
help-module-core = Núcleo
help-module-config = Configuración
help-module-greeting = Bienvenida y Despedida
help-module-mod = Moderación
help-module-ticket = Tickets
help-module-economy = Economía y XP
help-module-fun = Diversión

# Bienvenidas y previsualización
greeting-config-saved = Configuración de saludos actualizada para **{ $guild }**.
greeting-preview-sent = Vista previa renderizada con el pipeline real de saludos.
greeting-disabled = Los mensajes de { $kind } están desactivados en este servidor.

# Moderación extendida
mod-lock-applied = 🔒 Canal { $channel } bloqueado por { $moderator } ({ $reason }).
mod-unlock-applied = 🔓 Canal { $channel } desbloqueado por { $moderator } ({ $reason }).
mod-logs-title = 🛡️ Historial de moderación · { $user } ({ $count })
mod-logs-empty = No hay infracciones registradas para { $user }.
mod-no-active-sanction = No hay sanción activa de tipo { $action } para { $user }.

# Tickets extendidos
ticket-category-saved = 🎫 Categoría de tickets **{ $category }** guardada.
ticket-category-deleted = Categoría de tickets **{ $category }** eliminada.
ticket-category-not-found = No se encontró la categoría de tickets **{ $category }**.
ticket-duplicate-active = Ya tienes un ticket activo en **{ $category }** (#{ $ticket }).
ticket-list-title = 🎫 Resumen de tickets ({ $count })
ticket-list-empty = No se encontraron tickets con ese filtro.
ticket-notes-title = 📝 Notas internas · #{ $ticket } ({ $count })
ticket-notes-empty = No hay notas internas en el ticket #{ $ticket }.
ticket-transcript-dm = 📦 Archivo de transcripción comprimida adjunto para el ticket #{ $ticket } en **{ $guild }**.
ticket-btn-claim = Reclamar
ticket-btn-unclaim = Liberar
ticket-btn-close = Cerrar
ticket-btn-reopen = Reabrir
ticket-btn-transcript = Transcripción

# Diversión y auditoría
fun-dice-rolled = 🎲 Tiraste un d{ $sides } -> **{ $result }**
fun-8ball-answer = 🎱 La bola 8 cósmica dice: **{ $answer }**
audit-log-title = 📋 Evento de auditoría · { $action }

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

# Nebulosa — Contexto del producto anterior

Este documento resume el funcionamiento, la arquitectura, las decisiones históricas, los problemas conocidos y los activos visuales de la versión anterior de Nebulosa.

## Alcance del sistema retirado y activos conservados

* **Sistema retirado:** código de la aplicación y del dashboard web, esquema de base de datos y migraciones, configuraciones de servidores (guilds), configuración de permisos, historial de tickets y transcripciones, infracciones, datos de economía, pruebas, archivos de idioma (locales), configuración de despliegue y credenciales de Supabase.
* **Activos conservados fuera del repositorio anterior:** la credencial existente del bot de Discord y el archivo `Nebulosa-Assets.zip`.
* **Particularidad de la identidad en Discord:** la credencial existente pertenece a una aplicación de Discord ya creada, por lo que en la plataforma pueden seguir existiendo instalaciones previas en servidores, roles, mensajes, componentes persistentes y definiciones de comandos registradas anteriormente.

## Resumen general del producto anterior

El Nebulosa anterior era un bot de Discord desarrollado en Python con módulos de moderación, tickets de mesa de ayuda, recompensas de XP y monedas, bienvenidas/despedidas, configuración guiada (setup), utilidades/diversión y registro de auditoría y voz. Contaba además con un dashboard web en inglés que usaba Discord OAuth y compartía la misma base de datos con el bot. Las interacciones eran únicamente mediante slash commands y algunos componentes persistentes. Por separado, el staff podía escribir un mensaje de temporizador con prefijo de coma dentro de un canal de ticket reconocido; no era un prefijo global de comandos.

### Interacciones compartidas y modelo de permisos

* Los nombres de los slash commands estaban en inglés. El texto visible para el usuario seguía el idioma configurado en el servidor, con respaldo en español (`es`) e inglés (`en`) como único idioma alternativo. Las descripciones en Discord podían localizarse por separado.
* Las interacciones personales, administrativas o de configuración eran por lo general efímeras; las respuestas exitosas de moderación y diversión eran generalmente permanentes, con excepciones.
* Los permisos predeterminados de miembro en Discord controlaban la visibilidad ordinaria de los comandos, de manera separada a las verificaciones de autorización del servicio y a los propios permisos de Discord del bot. Los administradores pasaban las verificaciones personalizadas.
* Existían siete permisos configurables: `moderation.warn`, `moderation.mute`, `moderation.kick`, `moderation.ban`, `tickets.manage`, `economy.manage` y `greeting.manage`. Las claves de moderación hacían fallback al rol de moderador configurado; en permisos fuera de moderación, la ausencia de asignación denegaba el acceso. También existían verificaciones independientes por rol de moderador, solo administrador, autor del ticket, dueño del reclamo (claim-owner) y autor de la nota.
* Durante el arranque, el bot verificaba el acceso a la base de datos, cargaba cachés, registraba vistas persistentes, cargaba los slash commands y sincronizaba el árbol de comandos. Un fallo de conexión a la base de datos o de sincronización de comandos podía detener el arranque; un fallo en un módulo individual o en un suscriptor de caché degradaba el servicio. Una vez conectado a Discord, el bot rellenaba (backfill) configuraciones faltantes de servidores e intentaba reparar paneles de tickets ausentes.
* El bot recibía eventos del gateway de Discord para mensajes de servidor, eventos de miembros y estados de voz.

### Superficie anterior de slash commands (39 comandos invocables)

`?` indica un parámetro opcional.

| Comando o grupo | Parámetros y propósito |
| --- | --- |
| `/ping` · `/status` · `/help` | Latencia; estado/salud visible para el staff; ayuda con `module` opcional (sensible a mayúsculas/minúsculas exactas) y paginación. Todos efímeros. `/status` usaba el permiso por defecto Moderate Members de Discord, sin segunda verificación en tiempo de ejecución. |
| `/avatar` · `/serverinfo` · `/userinfo` | `member` objetivo opcional en avatar/userinfo (por defecto el invocador); serverinfo sin opciones. Todos efímeros. Avatar funcionaba en DMs; serverinfo devolvía un error inline en DM; userinfo esperaba un miembro de servidor y no manejaba DMs correctamente. |
| `/dice` · `/banana` · `/8ball` | Dice con `sides=6` (rango 2–100); banana sin opciones; 8ball con `question` obligatorio. Respuestas permanentes, cooldown de 5 s por usuario y comando, sin escrituras previstas en base de datos. 8ball escapaba Markdown y suprimía menciones. |
| `/setup` | Sin opciones. Configuración guiada efímera solo para administradores. |
| `/warn` · `/unwarn` | `member` y `reason` obligatorio para warn; `member` para unwarn. Requería permiso de advertencia. |
| `/mute` · `/unmute` | `member`, `duration=1h` opcional y `reason=""` para mute; `member` para unmute. Requería permiso de mute. |
| `/kick` · `/ban` | `member` y `reason` obligatorio; ban incluía `delete_days=0`. Permiso de kick/ban respectivamente, con confirmación previa. |
| `/tempban` · `/unban` | Tempban: `member`, `duration` obligatorio, `reason` opcional; unban: `user_id`. Requería permiso de ban. |
| `/lock` · `/unlock` · `/modlogs` | Lock/unlock aceptaban `channel` opcional (el actual por defecto); modlogs aceptaba `member`, `type` y `after` opcionales. Requerían rol de moderador configurado o administrador; modlogs era efímero. |
| `/daily` · `/coins` · `/leaderboard` · `/rank` | Daily sin opciones; coins y rank con `member` opcional; leaderboard con `lb_type=xp` o coins. Rank era efímero con un límite de un uso cada 15 s por usuario. |
| `/ticket_panel` · `/create_category` · `/list_categories` · `/delete_category` | Panel con `title`/`description_text` opcionales; create con `name` obligatorio y `emoji`/`description`/`position` opcionales; list sin opciones; delete con `category_id` y solo para administradores. El resto usaba `tickets.manage` con disponibilidad por defecto para administradores. |
| `/configure_fields set` · `/subticket create` | Fields: `category_id` y `fields_json` (`tickets.manage` más disponibilidad por defecto para admin). Subticket: `parent_id` opcional (`tickets.manage`). |
| `/reopen` · `/transfer` · `/unclaim` | Reopen con `ticket_ref` opcional; transfer con `member` objetivo; ambos usaban `tickets.manage`. Unclaim no tenía opciones y permitía al reclamante actual o a un mod/admin sin pasar por la matriz de permisos. |
| `/note add` · `/note list` · `/note delete` | `content`, sin opción y `note_id` respectivamente; requerían `tickets.manage`, y el borrado exigía además ser el autor de la nota. |
| `/sweep_integrity` · `/repair_ticket` | Sweep sin opciones; repair requería `ticket_ref`; ambos usaban `tickets.manage`. Repair aplicaba verificaciones independientes de autoridad y evidencia. |

El envío de bienvenidas, la auditoría, el registro de voz y el watchdog no registraban comandos. Las referencias previas en documentación o web a `/welcome`, `/goodbye` y sus comandos de prueba estaban obsoletas.

### Tickets: flujo de usuario, acciones del staff y recuperación

| Flujo | Comportamiento observado |
| --- | --- |
| Ingreso (Intake) | El miembro interactuaba con un panel publicado, elegía una categoría de forma efímera y completaba un modal con asunto, descripción y campos definidos por la categoría (los opcionales en blanco se omitían). El flujo buscaba limitar a un ticket activo por autor y categoría. Al completarse, se creaba un canal de Discord con formato de categoría/usuario/secuencia y un resumen fijado. La secuencia usaba el número máximo existente + 1 con reintento. |
| Estado y asignación | Estados: `open → claimed → closed`. Reclamar (claim) asignaba el ticket; pulsar el botón de reclamar en un ticket ya reclamado mostraba una confirmación de transferencia; `/transfer` cambiaba el asignado y fijaba el estado en `claimed`. Los botones verificaban rol de admin/mod configurado, mientras que `/transfer` usaba `tickets.manage`. Unclaim quitaba el asignado y devolvía el estado a `open` tras validar reclamante o mod, pero no bloqueaba por sí mismo tickets cerrados. |
| Edición de categoría | El staff podía cambiar la categoría de un ticket e intentar renombrar el canal. Las rutas por slash y por configuración guiada no compartían de forma uniforme las validaciones de duplicados, tickets existentes y definición de campos. El límite previsto era de tres campos por categoría, aunque no todos los editores lo aplicaban. |
| Notas y subtickets | Hasta 50 notas internas por ticket, eliminables solo por su autor. Los subtickets creaban canales separados vinculados a un ticket padre, con una profundidad máxima de 2. No todas las operaciones verificaban que el padre estuviera activo, y una ruta de creación de subticket omitía el ID de categoría del padre. |
| Cierre manual | El autor o el staff solicitaba el cierre y solo quien lo inició podía confirmarlo. Se intentaban entregas de transcripción, una actualización condicional en base de datos elegía un único proceso cerrador y se limpiaban temporizadores y caché. Un mensaje público mostraba una cuenta regresiva editada del 5 al 1 antes de eliminar el canal. La entrega en Discord, la auditoría y la persistencia no formaban una única transacción. |
| Temporizadores e inactividad | Los mensajes en un canal de ticket reconocido actualizaban la actividad. Un mensaje del staff con prefijo de coma y duración programaba el cierre (`<2h` o `>5d` pedía confirmación; `2h..5d` aplicaba directo) y `,cancel` lo cancelaba. Requería `tickets.manage` con un debounce de 15 s. Un scheduler leía timestamps persistidos cada 60 s y un escaneo horario de inactividad aplicaba un umbral de 48 h. Ambos cierres automáticos eran silenciosos y omitían canales faltantes en Discord. |
| Reapertura (Reopen) | Restauraba un ticket cerrado a abierto creando un canal nuevo y limpiando la marca de tiempo de cierre. |
| Integridad | Los eventos de borrado de canal y los barridos periódicos o manuales detectaban registros activos con canales faltantes o inconsistentes. La mutación automática requería corroboración y verificación previa (preflight), omitiendo casos sin resolver. La herramienta manual tenía validaciones independientes de actor y evidencia. La reparación automática no estaba completamente operativa en todas las rutas. |
| Transcripción | Generaba un HTML con autor, hora y texto, obteniendo hasta 5,000 mensajes del más antiguo al más reciente (sin adjuntos ni embeds). Intentaba guardarse en almacenamiento privado de objetos y enviarse por DM y a un canal de logs. El ticket guardaba la ruta del objeto privado, no una URL pública del CDN de Discord. |

Los identificadores persistentes usados eran `ticket:open`, `ticket:claim`, `ticket:close` y `ticket:edit-category`, junto con `confirm:confirm` y `confirm:cancel` para diálogos temporales. Los tiempos de espera eran de 300 s para selectores de categoría, 120 s para el modal de ingreso y 30 s para confirmaciones.

### Moderación: reglas y comportamiento ante fallos

* La validación de objetivos rechazaba acciones sobre uno mismo, sobre el propio bot y sobre usuarios con un rol igual o superior en la jerarquía del moderador o del bot, con excepciones para el propietario del servidor. No todas las demás cuentas bot estaban excluidas.
* `warn` registraba una infracción e incrementaba el contador de advertencias del miembro. Al llegar exactamente a 3 se aplicaba un mute de 1 h, y al llegar exactamente a 5 un kick. Si la acción automática del umbral fallaba, incrementar posteriormente el contador no provocaba un reintento. `unwarn` desactivaba la advertencia activa más reciente y restaba el contador. Un escaneo horario reducía las advertencias tras 30 días con un mínimo de cero.
* `mute` aplicaba primero el timeout en Discord; las duraciones mal formadas caían silenciosamente a 1 h. `unmute` retiraba el timeout y registraba la acción, pero no desactivaba el registro `MUTE` en la base de datos, haciendo que el campo `active` tuviera significados distintos según el tipo de infracción.
* `tempban` pedía confirmación, ejecutaba el ban en Discord y luego guardaba la fecha de expiración; un fallo en la escritura podía dejar un ban permanente. El escaneo horario de expiración normalmente llamaba primero a Discord y reintentaba filas fallidas, aunque ciertos casos de servidor u objetivo ausente se omitían en silencio. El `unban` manual desactivaba primero el registro `BAN` en base de datos y después llamaba a Discord, dejando inconsistencias si la llamada a Discord fallaba.
* `/lock` y `/unlock` modificaban permisos de escritura del canal; `/modlogs` consultaba el historial filtrado. Las acciones exitosas solían ser públicas, y algunos errores de validación también se mostraban públicamente en lugar de ser efímeros.

### Economía y niveles

* Todos los mensajes de usuarios no-bot en el servidor entraban al servicio de XP sin filtro adicional de contenido o canal. Los valores por defecto eran 10 XP por mensaje, cooldown persistido de 60 s, umbral base de 100 XP y multiplicador de 1.5. El incremento de XP y la actualización del nivel se escribían por separado. El aviso de subida de nivel ocurría antes de otorgar el rol, y solo se asignaba el rol configurado para el nivel final alcanzado. Si faltaba el canal de notificaciones configurado, el aviso se enviaba al canal de origen.
* `/daily` otorgaba por defecto 100 monedas con un cooldown de 24 h. La racha (streak) se calculaba según fechas de calendario UTC, sumando +10% por día adicional hasta un máximo de 7 días. Esta combinación de reloj de 24 h y calendario UTC podía reiniciar la racha al cruzar dos medianoches UTC incluso cerca de las 24 h. El reclamo usaba lectura seguida de escritura en lugar de una operación atómica. La ausencia de fila de saldo equivalía a cero.
* El leaderboard ordenaba por XP o monedas sin criterio secundario de desempate. El rango individual se calculaba como `1 + cantidad de puntajes estrictamente mayores`, por lo que los empates podían discrepar con la posición en el leaderboard; 0 XP mostraba rango 0. La caché de 30 s se indexaba por servidor y tipo de ordenamiento, ignorando la paginación, y no se invalidaba directamente al reclamar monedas. `/rank` generaba una imagen mediante un pool limitado a 3 renders concurrentes.

### Bienvenidas, configuración y funciones de bajo estado

* Las bienvenidas y despedidas ignoraban bots. Cada tipo requería estar habilitado y tener un canal válido antes de elegir entre texto o tarjeta PNG. La plantilla específica por tipo tenía prioridad sobre un tema heredado; valores desconocidos volvían al valor por defecto. Existían cuatro plantillas de tarjeta. La descarga de avatar o ícono era *best effort*, y solo las tarjetas aplicaban un límite de dos renders simultáneos por servidor (descartando excedentes). El modo texto omitía mensajes vacíos o solo con espacios y no incluía el CTA de onboarding presente en las tarjetas.
* Las vistas previas no reflejaban un envío real: podían ejecutarse con el módulo deshabilitado, omitían el throttling y el CTA, y no garantizaban que la configuración funcionara en un evento real. Algunas acciones del editor en Discord devolvían placeholders, mientras que el dashboard permitía modificar banderas de activación, textos y otros parámetros no expuestos en Discord.
* `/setup` ofrecía cinco pestañas: `tickets`, `welcome`, `goodbye`, `log` y `language`. Permitía gestionar categorías y campos personalizados, plantillas/canales/pruebas/limpieza de bienvenidas y logs, y cambio entre `es` y `en`, revalidando permisos del módulo. La navegación usaba botones persistentes de pestaña, actualización y cierre.
* `/banana` tenía una rama del 1% para un resultado especial de 30 cm, pero el arte especial también formaba parte del pool aleatorio normal, por lo que su aparición no garantizaba que hubiera ocurrido el evento del 1%. Ante assets faltantes o corruptos se generaba un placeholder. Los comandos de diversión no dependían de almacenamiento persistente.

### Auditoría, voz y observabilidad

* El módulo de auditoría registraba edición/borrado de mensajes, actualización/entrada/salida de miembros y creación/borrado de canales. Filtraba bots y DMs en mensajes y evitaba canales privados o no textuales en las rutas aplicables. Requería logging habilitado y un canal configurado; no reintentaba envíos fallidos ni objetivos faltantes. El borrado de canales también alimentaba las comprobaciones de integridad de tickets.
* El observador de voz registraba entradas, salidas, cambios de canal y transiciones de mute/deafen propio o de servidor (aplicando la primera coincidencia). Ignoraba bots y eventos sin canal de voz, aplicaba debounce de 2 s por servidor/miembro y operaba solo como observación, con reglas de visibilidad distintas al registro de mensajes.
* Los logs de aplicación, embeds de auditoría en Discord, auditoría de tickets y registros de fallos (crash records) se gestionaban por canales separados. El watchdog tenía cableado de heartbeat y un detector declarado de 30 s sin arranque confirmado. Existía un manejador global localizado de errores de slash commands, pero el cableado de la librería no enrutaba los errores hacia él de manera consistente; las pruebas unitarias con mocks no cubrían el flujo real de punta a punta.

### El dashboard web anterior

Era una herramienta administrativa solo en inglés.

| Superficie | Comportamiento |
| --- | --- |
| Inicio de sesión y selector de servidor | Usaba Discord OAuth con scopes de identidad y servidores. Listaba los servidores donde el usuario era administrador y el bot estaba activo, revalidando autorización en páginas y acciones del servidor. |
| Configuración del servidor | Editaba idioma, rol de moderador, canal y estado del log, categoría de tickets y un prefijo almacenado que ya no invocaba comandos. Incluía más códigos de idioma de los que soportaba el bot. |
| Economía y bienvenidas | Escribía recompensas, XP, roles/canales y opciones de bienvenida directo a la base de datos compartida. Su tema de bienvenida podía quedar anulado por una plantilla por tipo configurada desde Discord. |
| Tickets | Mostraba hasta 50 filas, árbol padre/hijo y feed de auditoría del servidor; permitía gestionar notas del staff y transferir tickets, y mostraba el comando de reapertura para ejecutarlo en Discord en lugar de crear canales desde la web. Los contadores se calculaban sobre esa lista limitada a 50. |

Las escrituras del dashboard usaban una credencial elevada de base de datos tras la validación de la aplicación. No eran equivalentes a las llamadas de servicio del bot: las transferencias no aplicaban todas las invariantes de estado y algunas escrituras no generaban registros de auditoría de tickets.

## Arquitectura de estado y operaciones anteriores

| Aspecto | Implementación en el sistema anterior |
| --- | --- |
| Aislamiento (Tenant) | Cada servidor (guild) era dueño de su configuración, miembros, economía, moderación, bienvenidas y tickets. Discord gestionaba canales, miembros, roles y mensajes; la app los vinculaba mediante IDs de Discord. |
| Registros durables | Configuraciones de servidor, saldos/XP/advertencias/timestamps de miembros, infracciones y expiraciones, categorías y campos personalizados, tickets (asignación, cierre programado, relación padre), notas, auditorías de tickets, opciones de bienvenida, configuración de retención y reportes de fallos. Las notas se eliminaban en cascada con su ticket; referencias de auditoría y enlaces de categoría podían limpiarse; el borrado de tickets padre estaba restringido. |
| Datos compartidos | Supabase/Postgres, API de datos y un rol de aplicación privilegiado. La mayoría de las tablas bloqueaban el acceso directo ordinario y el rol de la app omitía esas políticas, haciendo que las validaciones de aplicación y el filtrado por servidor fueran críticos. Las llamadas independientes no garantizaban transacciones multipaso. |
| Caché | Caché TTL en proceso por servidor (típicamente 300 s). Una suscripción saliente a Realtime invalidaba seis conjuntos de datos compartidos, con supresión de auto-eco y respaldo por sondeo/TTL. Una escritura desde el navegador no se reflejaba instantáneamente en el bot. |
| Trabajos programados (Jobs) | El scheduler de tickets (cada 60 s) y los escaneos horarios de inactividad, reparación e infracciones leían filas persistidas. Postgres programaba por separado la retención de tickets cerrados, metadatos de transcripciones, infracciones y crash records, además de un job independiente de auditoría. El orden de ejecución no garantizaba el éxito de jobs previos. |
| Recuperación | Respaldo semanal cifrado de la base de datos con retención de 30 días. Solo se había probado una restauración aislada de datos de aplicación; no se había validado una restauración completa que incluyera plataforma, autenticación y archivos en almacenamiento de objetos. |
| Entrega (Delivery) | El repositorio mantenía validaciones separadas para migraciones locales, CI, aceptación en Discord y lanzamiento; la reproducción exitosa de migraciones no garantizaba paridad en producción. |

## Justificación de decisiones arquitectónicas anteriores

| Decisión | Contexto histórico |
| --- | --- |
| Solo slash commands en lugar de prefijo + slash | Tener dos formas de invocación generó inconsistencias de autorización y privacidad. El temporizador con coma se conservó únicamente como interacción puntual dentro de canales de ticket. |
| Setup en Discord + panel web separado | El dashboard facilitaba formularios complejos y navegación; el setup guiado en Discord buscaba evitar configurar IDs o JSON manualmente. En la práctica, ambas responsabilidades terminaron superponiéndose. |
| Invariantes de tickets y reparación basada en evidencia | El comportamiento entre web y bot divergía. Dado que un canal ausente en Discord no siempre implicaba que el ticket debiera cerrarse, la reparación se diseñó para corroborar evidencia, ser idempotente y quedar auditada. |
| Realtime en lugar de webhook entrante | El desfase de caché entre procesos motivó un mecanismo de sincronización. Se descartó mantener un webhook/túnel entrante para evitar exponer un servicio adicional, optando por eventos salientes con respaldo por sondeo sobre la base de datos compartida. |
| Validaciones separadas de despliegue y restauración | Las pruebas unitarias, la revisión de código, la restauración de base de datos y las pruebas reales en Discord cubrían capas distintas; no se llegó a validar una recuperación integral de toda la plataforma. |

## Problemas, riesgos y limitaciones conocidos del sistema anterior

* Un job de retención podía afectar metadatos de transcripciones no expiradas mientras existieran filas expiradas, ya que no acotaba parte del borrado únicamente a los tickets seleccionados.
* El seguimiento de canales de tickets se inicializaba antes de que los servidores estuvieran listos; tras un reinicio, una entrada faltante en caché podía detener el rastreo de actividad y afectar el cierre automático.
* Operaciones como reclamo, transferencia, auditoría, expiración de sanciones y recompensas diarias podían completarse parcialmente o sufrir condiciones de carrera (*race conditions*).
* Algunas filas en base de datos se modificaban para reflejar acciones de Discord que habían fallado, mientras que otras acciones reales en Discord no quedaban registradas.
* El enrutamiento de errores de slash commands en ejecución, la activación del watchdog y las interacciones tras reinicios no quedaban validados por tests que invocaban métodos directamente.
* Las reglas de localización, permisos, configuración y auditoría variaban entre módulos y entre el bot y el dashboard.
* Algunas claves de caché filtraban por servidor pero omitían otras dimensiones de la consulta (como la paginación).
* Identificadores de componentes antiguos y configuraciones persistidas permanecían activos después de que las funciones que los originaron cambiaran o se retiraran.

## Assets visuales en `Nebulosa-Assets.zip`

El archivo `Nebulosa-Assets.zip` contiene diez recursos visuales (las rutas corresponden al interior del ZIP):

| Rutas dentro del ZIP | Descripción |
| --- | --- |
| `logo/Nebulosa-4x4.png`, `logo/Nebulosa-Banner.png` | Avatar/logo y banner de Nebulosa. |
| `assets/fonts/Inter-Regular.ttf` | Fuente tipográfica Inter Regular usada en el renderizado de imágenes. |
| `assets/images/banana.webp` | Ilustración independiente de banana. |
| `assets/images/banana/banana_01.webp` a `banana_05.webp` y `dorada.webp` | Variantes regulares y variante dorada (asociada a la rama rara del 1% en `/banana`, aunque también presente en el pool normal en el sistema anterior). |

Paleta de colores del branding anterior: violeta primario `#9B5DE5`, púrpura de acento `#A855F7`, éxito `#10B981`, advertencia `#F59E0B`, error `#EF4444`, info `#8B5CF6`, y colores decorativos opcionales `#FF2E97` y `#00E5FF`. El archivo incluye únicamente estos recursos gráficos y la fuente, sin código de maquetación ni capturas de interfaces anteriores.
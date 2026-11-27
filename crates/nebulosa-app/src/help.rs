//! Interactive `/help` command catalog covering all 7 planned vertical modules
//! with case-insensitive multilingual search across `es`, `en`, `ja`, and `zh-CN`.

use nebulosa_domain::Locale;

/// The 7 planned vertical modules of `NebulosaBot`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HelpModule {
    /// Core administrative & diagnostic commands (`/setup`, `/doctor`, `/info`, `/help`).
    Core,
    /// Dedicated guild configuration subcommands (`/config`).
    Config,
    /// Member welcome & goodbye cards and `dry_run` previews.
    Greeting,
    /// Guild moderation suite (`/mod`).
    Moderation,
    /// Support tickets & staff bar (`/ticket`).
    Tickets,
    /// Economy, XP, daily streak & rank cards (`/economy`).
    Economy,
    /// Cosmic fun commands & `/banana` (`/fun`).
    Fun,
}

impl HelpModule {
    /// All 7 vertical modules in canonical display order.
    pub const ALL: [Self; 7] = [
        Self::Core,
        Self::Config,
        Self::Greeting,
        Self::Moderation,
        Self::Tickets,
        Self::Economy,
        Self::Fun,
    ];

    /// Stable machine-readable module slug.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::Config => "config",
            Self::Greeting => "greeting",
            Self::Moderation => "mod",
            Self::Tickets => "ticket",
            Self::Economy => "economy",
            Self::Fun => "fun",
        }
    }

    /// Fluent localization key for this module's display label.
    #[must_use]
    pub const fn ftl_key(self) -> &'static str {
        match self {
            Self::Core => "help-module-core",
            Self::Config => "help-module-config",
            Self::Greeting => "help-module-greeting",
            Self::Moderation => "help-module-mod",
            Self::Tickets => "help-module-ticket",
            Self::Economy => "help-module-economy",
            Self::Fun => "help-module-fun",
        }
    }

    /// Parses a module slug case-insensitively.
    #[must_use]
    pub fn from_slug(raw: &str) -> Option<Self> {
        let normalized = raw.trim().to_ascii_lowercase();
        match normalized.as_str() {
            "core" | "nucleo" => Some(Self::Core),
            "config" | "configuration" | "setup" => Some(Self::Config),
            "greeting" | "welcome" | "goodbye" => Some(Self::Greeting),
            "mod" | "moderation" => Some(Self::Moderation),
            "ticket" | "tickets" => Some(Self::Tickets),
            "economy" | "xp" => Some(Self::Economy),
            "fun" | "banana" => Some(Self::Fun),
            _ => None,
        }
    }
}

/// Availability tag distinguishing live commands from upcoming phase slices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandAvailability {
    /// Registered and operational in the live bot.
    Active,
    /// Planned vertical module scheduled for an upcoming phase.
    Upcoming {
        /// Delivery phase tag (for example `"Phase 5"`).
        phase: &'static str,
    },
}

impl CommandAvailability {
    /// Returns `true` when the command is live right now.
    #[must_use]
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Active)
    }
}

/// Four-locale static string bundle for catalog titles and descriptions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalizedText {
    /// Spanish (`es`).
    pub es: &'static str,
    /// English (`en`).
    pub en: &'static str,
    /// Japanese (`ja`).
    pub ja: &'static str,
    /// Simplified Chinese (`zh-CN`).
    pub zh_cn: &'static str,
}

impl LocalizedText {
    /// Returns the text matching `locale`.
    #[must_use]
    pub const fn get(self, locale: Locale) -> &'static str {
        match locale {
            Locale::Es => self.es,
            Locale::En => self.en,
            Locale::Ja => self.ja,
            Locale::ZhCn => self.zh_cn,
        }
    }

    /// Returns `true` if any of the 4 locale strings contains `needle_lower` case-insensitively.
    #[must_use]
    pub fn matches_case_insensitive(self, needle_lower: &str) -> bool {
        [self.es, self.en, self.ja, self.zh_cn]
            .into_iter()
            .any(|text| text.to_lowercase().contains(needle_lower))
    }
}

/// Single command or module entry inside [`HelpCatalog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelpEntry {
    /// Unique canonical identifier (for example `"setup"` or `"mod"`).
    pub id: &'static str,
    /// Primary Discord slash command label (for example `"/setup"`).
    pub command: &'static str,
    /// Vertical module grouping.
    pub module: HelpModule,
    /// Active vs upcoming roadmap tag.
    pub availability: CommandAvailability,
    /// Alternative names and command aliases.
    pub aliases: &'static [&'static str],
    /// Localized concise title across all 4 locales.
    pub title: LocalizedText,
    /// Localized summary across all 4 locales.
    pub summary: LocalizedText,
    /// Concise usage syntax.
    pub usage: &'static str,
    /// Multilingual search keywords (`es`, `en`, `ja`, `zh-CN`).
    pub search_tokens: &'static [&'static str],
}

/// Immutable command catalog powering `/help` and live autocomplete.
#[derive(Debug, Clone)]
pub struct HelpCatalog {
    entries: &'static [HelpEntry],
}

impl Default for HelpCatalog {
    fn default() -> Self {
        Self::standard()
    }
}

const STANDARD_ENTRIES: &[HelpEntry] = &[
    HelpEntry {
        id: "setup",
        command: "/setup",
        module: HelpModule::Core,
        availability: CommandAvailability::Active,
        aliases: &["configurar", "settings", "control", "設定", "设置", "配置"],
        title: LocalizedText {
            es: "Centro de Control",
            en: "Control Center",
            ja: "コントロールセンター",
            zh_cn: "控制中心",
        },
        summary: LocalizedText {
            es: "Configura idioma, política de acceso, rol moderador, canal de auditoría y módulos.",
            en: "Configure language, access policy, moderator role, audit channel, and modules.",
            ja: "言語、権限ポリシー、モデレーターロール、監査チャンネル、各モジュールを設定します。",
            zh_cn: "配置服务器语言、权限策略、版主角色、审计频道与核心模块。",
        },
        usage: "/setup [locale] [setup_policy] [moderator_role] [audit_channel] [welcome] [goodbye] [xp] [tickets] [daily]",
        search_tokens: &[
            "setup", "idioma", "locale", "language", "policy", "role", "audit", "rbac", "turso",
            "設定", "言語", "配置", "语言",
        ],
    },
    HelpEntry {
        id: "doctor",
        command: "/doctor",
        module: HelpModule::Core,
        availability: CommandAvailability::Active,
        aliases: &[
            "diag",
            "diagnostics",
            "diagnostico",
            "diagnóstico",
            "health",
            "診断",
            "诊断",
        ],
        title: LocalizedText {
            es: "Telemetría y Diagnóstico",
            en: "Live Telemetry & Diagnostics",
            ja: "ライブテレメトリ診断",
            zh_cn: "实时遥测与诊断",
        },
        summary: LocalizedText {
            es: "Inspecciona idioma activo, Dual-DB, motor WebP, módulos configurados y permisos del bot.",
            en: "Inspect active locale, Dual-DB backend, WebP renderer, configured modules, and bot permissions.",
            ja: "言語、Dual-DB、WebP描画エンジン、設定済みモジュール、Bot権限を診断します。",
            zh_cn: "检查当前语言、双数据库引擎、WebP 渲染状态、模块配置及机器人权限预检。",
        },
        usage: "/doctor",
        search_tokens: &[
            "doctor",
            "diagnostico",
            "diagnóstico",
            "diagnostics",
            "permissions",
            "preflight",
            "webp",
            "database",
            "診断",
            "権限",
            "诊断",
            "权限",
        ],
    },
    HelpEntry {
        id: "info",
        command: "/info",
        module: HelpModule::Core,
        availability: CommandAvailability::Active,
        aliases: &[
            "server",
            "user",
            "bot",
            "whois",
            "informacion",
            "情報",
            "信息",
        ],
        title: LocalizedText {
            es: "Tarjetas de Información",
            en: "Server, User & Bot Info",
            ja: "サーバー・ユーザー・Bot情報",
            zh_cn: "服务器、成员与机器人信息",
        },
        summary: LocalizedText {
            es: "Muestra tarjetas enriquecidas del servidor, perfil de miembro o estado del bot.",
            en: "Display rich Components V2 cards for server overview, user profile, or bot telemetry.",
            ja: "サーバー概要、メンバー情報、Botの稼働状況をComponents V2カードで表示します。",
            zh_cn: "以 Components V2 卡片展示服务器概览、成员档案或机器人运行状态。",
        },
        usage: "/info <server|user|bot>",
        search_tokens: &[
            "info",
            "server",
            "user",
            "bot",
            "profile",
            "servidor",
            "usuario",
            "サーバー",
            "ユーザー",
            "服务器",
            "成员",
        ],
    },
    HelpEntry {
        id: "help",
        command: "/help",
        module: HelpModule::Core,
        availability: CommandAvailability::Active,
        aliases: &["ayuda", "commands", "comandos", "ヘルプ", "帮助"],
        title: LocalizedText {
            es: "Guía Interactiva",
            en: "Interactive Help Guide",
            ja: "インタラクティブヘルプ",
            zh_cn: "交互式帮助指南",
        },
        summary: LocalizedText {
            es: "Explora todos los comandos activos y próximos módulos con autocompletado multilingüe.",
            en: "Browse active commands and upcoming vertical modules with multilingual autocomplete.",
            ja: "多言語オートコンプリート対応で有効なコマンドと今後のモジュールを確認できます。",
            zh_cn: "通过多语言自动补全浏览已上线指令与即将推出的功能模块。",
        },
        usage: "/help [command] [module]",
        search_tokens: &[
            "help",
            "ayuda",
            "commands",
            "comandos",
            "catalog",
            "autocomplete",
            "ヘルプ",
            "コマンド",
            "帮助",
            "指令",
        ],
    },
    HelpEntry {
        id: "config",
        command: "/config",
        module: HelpModule::Config,
        availability: CommandAvailability::Upcoming { phase: "Phase 4+" },
        aliases: &[
            "settings",
            "thresholds",
            "retention",
            "configuracion",
            "設定詳細",
            "高级配置",
        ],
        title: LocalizedText {
            es: "Configuración Avanzada",
            en: "Advanced Guild Configuration",
            ja: "詳細サーバー設定",
            zh_cn: "高级服务器配置",
        },
        summary: LocalizedText {
            es: "Ajustes finos de umbrales de advertencias, roles por permiso y retención; base activa en /setup.",
            en: "Fine-grained warn thresholds, per-permission role matrix, and retention; core controls live in /setup.",
            ja: "警告しきい値や権限ロール詳細を設定予定。基本設定は /setup で利用可能です。",
            zh_cn: "精细化警告阈值、权限角色矩阵与保留策略配置；核心配置已在 /setup 中上线。",
        },
        usage: "/config (use /setup today)",
        search_tokens: &[
            "config",
            "settings",
            "thresholds",
            "rbac",
            "retention",
            "configuracion",
            "設定",
            "配置",
        ],
    },
    HelpEntry {
        id: "greeting",
        command: "/welcome · /goodbye",
        module: HelpModule::Greeting,
        availability: CommandAvailability::Upcoming { phase: "Phase 4" },
        aliases: &[
            "welcome",
            "goodbye",
            "bienvenida",
            "despedida",
            "dry_run",
            "挨拶",
            "欢迎",
        ],
        title: LocalizedText {
            es: "Bienvenida y Despedida",
            en: "Welcome & Goodbye Cards",
            ja: "ウェルカム＆お見送りカード",
            zh_cn: "欢迎与告别视觉卡片",
        },
        summary: LocalizedText {
            es: "Tarjetas animadas WebP/PNG al entrar o salir miembros con vista previa dry_run.",
            en: "Animated WebP/PNG arrival and departure cards with queued fallback and dry_run previews.",
            ja: "入退室時のアニメーションWebP/PNGカードとdry_runプレビューを提供します。",
            zh_cn: "成员加入与离开时发送动态 WebP/PNG 视觉卡片并支持 dry_run 预览。",
        },
        usage: "/setup welcome:true | upcoming Phase 4 dry_run",
        search_tokens: &[
            "welcome",
            "goodbye",
            "greeting",
            "bienvenida",
            "despedida",
            "card",
            "dry_run",
            "挨拶",
            "欢迎",
            "告别",
        ],
    },
    HelpEntry {
        id: "mod",
        command: "/mod",
        module: HelpModule::Moderation,
        availability: CommandAvailability::Upcoming { phase: "Phase 5" },
        aliases: &[
            "moderation",
            "moderacion",
            "moderación",
            "warn",
            "mute",
            "kick",
            "ban",
            "tempban",
            "モデレーション",
            "管理",
        ],
        title: LocalizedText {
            es: "Suite de Moderación",
            en: "Moderation Suite",
            ja: "モデレーション機能",
            zh_cn: "服务器管理套件",
        },
        summary: LocalizedText {
            es: "warn, unwarn, mute, unmute, kick, ban, tempban, unban, lock, unlock y logs atómicos.",
            en: "warn, unwarn, mute, unmute, kick, ban, tempban, unban, lock, unlock, and atomic logs.",
            ja: "警告、ミュート、キック、BAN、一時BAN、チャンネルロックと履歴管理を提供します。",
            zh_cn: "提供警告、禁言、踢出、封禁、临时封禁、频道锁定与原子化记录管理。",
        },
        usage: "/mod <warn|unwarn|mute|unmute|kick|ban|tempban|unban|lock|unlock|logs>",
        search_tokens: &[
            "mod",
            "moderation",
            "moderacion",
            "moderación",
            "warn",
            "mute",
            "kick",
            "ban",
            "tempban",
            "lock",
            "モデレーション",
            "処罰",
            "管理",
            "封禁",
        ],
    },
    HelpEntry {
        id: "ticket",
        command: "/ticket",
        module: HelpModule::Tickets,
        availability: CommandAvailability::Upcoming { phase: "Phase 6" },
        aliases: &[
            "tickets",
            "support",
            "soporte",
            "panel",
            "transcript",
            "チケット",
            "工单",
        ],
        title: LocalizedText {
            es: "Mesa de Soporte y Tickets",
            en: "Support Tickets & Transcripts",
            ja: "サポートチケットシステム",
            zh_cn: "工单支持与存档系统",
        },
        summary: LocalizedText {
            es: "Paneles, formularios de 3 campos, subtickets, barra staff V2, temporizador 36h/48h y HTML.",
            en: "Category panels, 3-field modals, subtickets, V2 staff bar, 36h/48h auto-close, and HTML transcripts.",
            ja: "カテゴリパネル、3項目モーダル、サブチケット、36h/48h自動クローズとHTMLログ対応。",
            zh_cn: "分类面板、三字段表单、子工单、V2 管理栏、36h/48h 自动关闭与 HTML 记录。",
        },
        usage: "/ticket <panel|open|claim|transfer|unclaim|close|reopen|subticket|note|timer>",
        search_tokens: &[
            "ticket",
            "tickets",
            "support",
            "soporte",
            "subticket",
            "transcript",
            "timer",
            "チケット",
            "サポート",
            "工单",
            "支持",
        ],
    },
    HelpEntry {
        id: "economy",
        command: "/economy",
        module: HelpModule::Economy,
        availability: CommandAvailability::Upcoming { phase: "Phase 7" },
        aliases: &[
            "daily",
            "coins",
            "leaderboard",
            "rank",
            "xp",
            "economia",
            "経済",
            "经济",
        ],
        title: LocalizedText {
            es: "Economía, XP y Ranking",
            en: "Economy, XP & Leaderboard",
            ja: "経済・XP・ランキング",
            zh_cn: "经济系统、经验与排行榜",
        },
        summary: LocalizedText {
            es: "daily con gracia de 48h, monedas, clasificación paginada y tarjeta animada /rank.",
            en: "48h rolling-grace daily claims, coins, paginated leaderboard, and animated /rank cards.",
            ja: "48時間猶予付きデイリー報酬、コイン、ページ対応ランキングと/rankカード。",
            zh_cn: "支持 48 小时宽限期的每日签到、金币、分页排行榜与动态 /rank 卡片。",
        },
        usage: "/economy <daily|coins|leaderboard|rank>",
        search_tokens: &[
            "economy",
            "economia",
            "daily",
            "coins",
            "xp",
            "rank",
            "leaderboard",
            "streak",
            "経済",
            "ランキング",
            "经济",
            "签到",
        ],
    },
    HelpEntry {
        id: "fun",
        command: "/fun",
        module: HelpModule::Fun,
        availability: CommandAvailability::Upcoming { phase: "Phase 7" },
        aliases: &[
            "banana",
            "dice",
            "8ball",
            "dorada",
            "diversion",
            "お楽しみ",
            "趣味",
        ],
        title: LocalizedText {
            es: "Diversión Cósmica",
            en: "Cosmic Fun & /banana",
            ja: "お楽しみコマンド",
            zh_cn: "星际趣味指令",
        },
        summary: LocalizedText {
            es: "Dados, 8ball y /banana con variante legendaria dorada del 1% y tarjeta animada.",
            en: "Dice, 8ball, and /banana featuring the isolated 1% Golden Banana animated card.",
            ja: "ダイス、8ball、そして1%確率の伝説ゴールデンバナナ演出付き/bananaを提供。",
            zh_cn: "包含骰子、8ball 与自带 1% 传说黄金香蕉独立奖池的动态 /banana 卡片。",
        },
        usage: "/fun <dice|banana|8ball>",
        search_tokens: &[
            "fun",
            "banana",
            "dorada",
            "dice",
            "8ball",
            "diversion",
            "お楽しみ",
            "バナナ",
            "趣味",
            "香蕉",
        ],
    },
];

impl HelpCatalog {
    /// Returns the canonical Nebulosa command & module catalog.
    #[must_use]
    pub const fn standard() -> Self {
        Self {
            entries: STANDARD_ENTRIES,
        }
    }

    /// Returns all entries in catalog order.
    #[must_use]
    pub const fn entries(&self) -> &'static [HelpEntry] {
        self.entries
    }

    /// Counts entries that are currently active.
    #[must_use]
    pub fn active_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.availability.is_active())
            .count()
    }

    /// Filters entries belonging to `module`.
    #[must_use]
    pub fn by_module(&self, module: HelpModule) -> Vec<&'static HelpEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.module == module)
            .collect()
    }

    /// Resolves an exact or alias command identifier case-insensitively.
    #[must_use]
    pub fn resolve(&self, query: &str) -> Option<&'static HelpEntry> {
        let needle = normalize_query(query);
        if needle.is_empty() {
            return None;
        }

        if let Some(exact) = self.entries.iter().find(|entry| {
            entry.id.eq_ignore_ascii_case(&needle)
                || normalize_query(entry.command) == needle
                || entry
                    .aliases
                    .iter()
                    .any(|alias| normalize_query(alias) == needle)
        }) {
            return Some(exact);
        }

        self.entries.iter().find(|entry| {
            [
                entry.title.es,
                entry.title.en,
                entry.title.ja,
                entry.title.zh_cn,
            ]
            .into_iter()
            .any(|t| t.to_lowercase() == needle)
        })
    }

    /// Searches catalog entries case-insensitively across command names, aliases,
    /// multilingual titles/summaries (`es`, `en`, `ja`, `zh-CN`), and search tokens.
    #[must_use]
    pub fn search(&self, query: &str, locale: Locale, limit: usize) -> Vec<&'static HelpEntry> {
        self.search_in_module(query, locale, None, limit)
    }

    /// Searches catalog entries filtered optionally by [`HelpModule`] before applying `limit`.
    #[must_use]
    pub fn search_in_module(
        &self,
        query: &str,
        locale: Locale,
        module_filter: Option<HelpModule>,
        limit: usize,
    ) -> Vec<&'static HelpEntry> {
        if limit == 0 {
            return Vec::new();
        }
        let max_items = limit.min(25);
        let needle = normalize_query(query);

        if needle.is_empty() {
            let mut active: Vec<&'static HelpEntry> = self
                .entries
                .iter()
                .filter(|e| module_filter.is_none_or(|m| e.module == m))
                .filter(|e| e.availability.is_active())
                .collect();
            let upcoming: Vec<&'static HelpEntry> = self
                .entries
                .iter()
                .filter(|e| module_filter.is_none_or(|m| e.module == m))
                .filter(|e| !e.availability.is_active())
                .collect();
            active.extend(upcoming);
            active.truncate(max_items);
            return active;
        }

        let mut scored: Vec<(u16, usize, &'static HelpEntry)> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| module_filter.is_none_or(|m| entry.module == m))
            .filter_map(|(idx, entry)| {
                score_entry(entry, &needle, locale).map(|score| (score, idx, entry))
            })
            .collect();

        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored
            .into_iter()
            .take(max_items)
            .map(|(_, _, entry)| entry)
            .collect()
    }
}

fn normalize_query(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|ch| {
            !matches!(
                ch,
                '\u{061C}'
                    | '\u{200E}'
                    | '\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{FEFF}'
            )
        })
        .collect();
    cleaned.trim().trim_start_matches('/').to_lowercase()
}

fn score_entry(entry: &HelpEntry, needle: &str, locale: Locale) -> Option<u16> {
    let id_lower = entry.id.to_lowercase();
    let cmd_lower = normalize_query(entry.command);
    let mod_slug = entry.module.slug();
    let local_title = entry.title.get(locale).to_lowercase();

    let base = if id_lower == needle || cmd_lower == needle {
        100
    } else if entry
        .aliases
        .iter()
        .any(|alias| normalize_query(alias) == needle)
    {
        90
    } else if id_lower.starts_with(needle) || cmd_lower.starts_with(needle) {
        80
    } else if entry
        .aliases
        .iter()
        .any(|alias| normalize_query(alias).starts_with(needle))
    {
        70
    } else if local_title.starts_with(needle) {
        65
    } else if id_lower.contains(needle)
        || cmd_lower.contains(needle)
        || mod_slug.contains(needle)
        || entry
            .aliases
            .iter()
            .any(|alias| normalize_query(alias).contains(needle))
    {
        55
    } else if entry
        .search_tokens
        .iter()
        .any(|tok| tok.to_lowercase().contains(needle))
    {
        45
    } else if entry.title.matches_case_insensitive(needle) {
        35
    } else if entry.summary.matches_case_insensitive(needle) {
        25
    } else {
        return None;
    };

    let active_bonus = u16::from(entry.availability.is_active()) * 5;
    Some(base + active_bonus)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn catalog_covers_all_seven_vertical_modules_with_active_and_upcoming_tags() {
        let catalog = HelpCatalog::standard();
        let present_modules: BTreeSet<HelpModule> =
            catalog.entries().iter().map(|e| e.module).collect();

        for module in HelpModule::ALL {
            assert!(
                present_modules.contains(&module),
                "missing help coverage for module {module:?}"
            );
        }
        assert_eq!(present_modules.len(), 7);

        for active_id in ["setup", "doctor", "info", "help"] {
            let entry = catalog.resolve(active_id);
            assert!(entry.is_some(), "missing active command {active_id}");
            if let Some(entry) = entry {
                assert!(entry.availability.is_active());
            }
        }

        for upcoming_id in ["mod", "ticket", "economy", "fun"] {
            let entry = catalog.resolve(upcoming_id);
            assert!(entry.is_some(), "missing upcoming module {upcoming_id}");
            if let Some(entry) = entry {
                assert!(!entry.availability.is_active());
            }
        }
    }

    #[test]
    fn autocomplete_search_is_case_insensitive_across_all_four_locales() {
        let catalog = HelpCatalog::standard();

        // Empty query returns active commands first and respects limit <= 25.
        let initial = catalog.search("", Locale::En, 25);
        assert!(!initial.is_empty());
        assert!(initial[0].availability.is_active());

        // Case-insensitive command & alias matching.
        let setup_upper = catalog.search("SETUP", Locale::Es, 10);
        assert_eq!(setup_upper.first().map(|e| e.id), Some("setup"));

        let config_alias = catalog.search("SeTtInGs", Locale::En, 10);
        assert!(
            config_alias
                .iter()
                .any(|e| e.id == "setup" || e.id == "config")
        );

        // Multilingual search tokens & localized descriptions across es, en, ja, zh-CN.
        assert!(
            catalog
                .search("DIAGNÓSTICO", Locale::En, 10)
                .iter()
                .any(|e| e.id == "doctor")
        );
        assert!(
            catalog
                .search("ヘルプ", Locale::Es, 10)
                .iter()
                .any(|e| e.id == "help")
        );
        assert!(
            catalog
                .search("工单", Locale::En, 10)
                .iter()
                .any(|e| e.id == "ticket")
        );
        assert!(
            catalog
                .search("BANANA", Locale::Ja, 10)
                .iter()
                .any(|e| e.id == "fun")
        );
        assert!(
            catalog
                .search("MODERACIÓN", Locale::ZhCn, 10)
                .iter()
                .any(|e| e.id == "mod")
        );

        // Leading slash resolve works case-insensitively.
        assert_eq!(catalog.resolve("/DoCtOr").map(|e| e.id), Some("doctor"));
    }
}

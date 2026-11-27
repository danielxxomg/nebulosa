# Twilight 0.18.0 & `twilight-interactions 0.18.0` Reference

Verified against `twilight-model`, `twilight-http`, `twilight-gateway`, `twilight-cache-inmemory`, `twilight-util`, `twilight-validate` `0.18.0` and `twilight-interactions` `0.18.0` (MSRV `1.89`, edition `2024`).

## 1. TLS Crypto Provider Initialization

When `rustls 0.23` appears across multiple crates (`twilight-http`/`twilight-gateway`, `sqlx`, `turso`), install one provider explicitly at the top of `main` before creating `Client` or `Shard`:

```rust
let _ = rustls::crypto::ring::default_provider().install_default();
```

## 2. Components V2 (`twilight-model` + `twilight-util` + `twilight-validate`)

### Flag & Builder Ordering Invariant

`CreateMessage::components` validates immediately against `fields.flags` inside `twilight_http::request::channel::message::create_message`. **Always call `.flags(...)` before `.components(...)`:**

```rust
use twilight_model::channel::message::{Component, MessageFlags};

let msg = http
    .create_message(channel_id)
    .flags(MessageFlags::IS_COMPONENTS_V2)
    .components(&components)
    .await?;
```

- `MessageFlags::IS_COMPONENTS_V2` (`1 << 15`) forbids top-level `content`, `embeds`, `stickers`, and `polls`.
- `twilight_validate::component::COMPONENT_V2_COUNT` caps **total recursive components** (`Component::component_count()`) at `40` (vs V1's `5` root components).

### `Component` Enum Variants (`twilight_model::channel::message::Component`)

| Variant | Inner Type | Builder in `twilight_util::builder::message` | Validation Rules (`twilight-validate`) |
|---|---|---|---|
| `Container` | `Container` | `ContainerBuilder` | Holds `ActionRow`, `TextDisplay`, `Section`, `MediaGallery`, `Separator`, `File` (max 10 children). Optional `accent_color: Option<Option<u32>>`, `spoiler`. |
| `Section` | `Section` | `SectionBuilder` | `1..=3` `TextDisplay` children + `accessory: Box<Component>` (`Button` or `Thumbnail` only). |
| `MediaGallery` | `MediaGallery` | **No builder** — construct struct directly | `1..=10` `MediaGalleryItem`; item `description` <= `1024` chars. |
| `TextDisplay` | `TextDisplay` | `TextDisplayBuilder` | Markdown content <= `2000` chars (`TEXT_DISPLAY_CONTENT_LENGTH_MAX`). |
| `Separator` | `Separator` | `SeparatorBuilder` | `divider: Option<bool>`, `spacing: Option<SeparatorSpacingSize>` (`Small` / `Large`). |
| `Thumbnail` | `Thumbnail` | `ThumbnailBuilder` | `Section` accessory only; `description` <= `1024` chars. |
| `File` | `FileDisplay` | `FileDisplayBuilder` | Attached `attachment://<name>` display. |
| `Label` | `Label` | `LabelBuilder` | Modal-only wrapper (`label` <= `45` chars, `description` <= `100` chars). Wraps `TextInput`, `SelectMenu`, `FileUpload`, `Checkbox`, `CheckboxGroup`. |
| `FileUpload` | `FileUpload` | `FileUploadBuilder` | Modal-only inside `Label`; `min_values`/`max_values` <= `10`, `file_types` <= `10`. |
| `Checkbox` | `Checkbox` | `CheckboxBuilder` | Modal-only inside `Label`; `custom_id` 1..=100 chars, `default: Option<bool>`. |
| `CheckboxGroup` | `CheckboxGroup` | `CheckboxGroupBuilder` + `CheckboxGroupOptionBuilder` | Modal-only inside `Label`; `1..=10` options, `min_values`/`max_values` <= `10`. If `min_values == 0`, `required` must be `false`. |
| `ActionRow` / `Button` / `SelectMenu` / `TextInput` | Standard | `ActionRowBuilder`, `ButtonBuilder`, `SelectMenuBuilder`, `TextInputBuilder` | Inside V2 messages, `ActionRow` holds interactive buttons/selects; `TextInput` inside modal `Label` (or legacy `ActionRow`). |

Putting `TextInput`, `FileUpload`, `Checkbox`, or `CheckboxGroup` at message/modal root fails `twilight_validate::component::component_v2` with `InvalidRootComponent`.

### Direct `MediaGallery` + `ContainerBuilder` Recipe

```rust
use twilight_model::channel::message::{
    Component,
    component::{MediaGallery, MediaGalleryItem, SeparatorSpacingSize, UnfurledMediaItem},
};
use twilight_util::builder::message::{
    ContainerBuilder, SectionBuilder, SeparatorBuilder, TextDisplayBuilder, ThumbnailBuilder,
};

let media = UnfurledMediaItem {
    content_scan_metadata: None,
    content_type: None,
    height: None,
    proxy_url: None,
    url: "attachment://welcome.webp".to_owned(),
    width: None,
};

let gallery = Component::MediaGallery(MediaGallery {
    id: None,
    items: vec![MediaGalleryItem {
        description: Some("Nebulosa welcome card".to_owned()),
        media: media.clone(),
        spoiler: None,
    }],
});

let header = SectionBuilder::new(ThumbnailBuilder::new(media).build())
    .component(TextDisplayBuilder::new("## Welcome aboard"))
    .build();

let container = ContainerBuilder::new()
    .accent_color(Some(0x9B5DE5))
    .component(header)
    .component(SeparatorBuilder::new().spacing(SeparatorSpacingSize::Small).build())
    .component(gallery)
    .build();

let components = [Component::Container(container)];
```

## 3. Gateway Sharding & Pre-Parse Event Filtering

Use `Shard::new` with `EventTypeFlags` via `StreamExt::next_event` so unwanted gateway payloads are skipped before full JSON deserialization:

```rust
use twilight_gateway::{Event, EventTypeFlags, Intents, Shard, ShardId, StreamExt as _};

let intents = Intents::GUILDS
    | Intents::GUILD_MEMBERS
    | Intents::GUILD_MESSAGES
    | Intents::GUILD_VOICE_STATES;

let wanted = EventTypeFlags::READY
    | EventTypeFlags::GUILD_CREATE
    | EventTypeFlags::GUILD_DELETE
    | EventTypeFlags::GUILD_MEMBER_ADD
    | EventTypeFlags::GUILD_MEMBER_REMOVE
    | EventTypeFlags::INTERACTION_CREATE
    | EventTypeFlags::MESSAGE_CREATE
    | EventTypeFlags::VOICE_STATE_UPDATE;

let mut shard = Shard::new(ShardId::ONE, token, intents);
while let Some(item) = shard.next_event(wanted).await {
    let Ok(event) = item else { continue };
    match event {
        Event::InteractionCreate(ix) => { /* dispatch */ }
        _ => {}
    }
}
```

- **Pterodactyl minimal-C option:** Default `twilight-gateway` enables `zstd` (`zstd-safe 7.2.1` C build). Use `default-features = false, features = ["rustls-platform-verifier", "zlib"]` for pure-Rust `zlib-rs` transport compression when avoiding extra C deps.
- Multi-shard bots: use `twilight_gateway::create_recommended(&http, config, |_, builder| builder.build()).await?`.

## 4. Minimal `DefaultInMemoryCache` Configuration

Bound RAM by selecting only required `ResourceType` flags and disabling message history caching when unused:

```rust
use twilight_cache_inmemory::{DefaultInMemoryCache, ResourceType};

let cache = DefaultInMemoryCache::builder()
    .resource_types(
        ResourceType::GUILD
            | ResourceType::CHANNEL
            | ResourceType::ROLE
            | ResourceType::MEMBER
            | ResourceType::USER_CURRENT
            | ResourceType::VOICE_STATE,
    )
    .message_cache_size(0)
    .build();
```

## 5. `twilight-interactions 0.18.0` & Clean Command Sync

Derive `CommandModel` + `CreateCommand` (with `AutocompleteValue` on partial autocomplete structs) and replace the application command tree atomically on startup:

```rust
use twilight_interactions::command::{CommandModel, CreateCommand, ResolvedUser};
use twilight_model::application::command::Command;

#[derive(CommandModel, CreateCommand)]
#[command(name = "info", desc = "Inspect server or user details")]
pub struct InfoCommand {
    /// Target user
    pub user: Option<ResolvedUser>,
}

pub async fn sync_commands(
    http: &twilight_http::Client,
    app_id: twilight_model::id::Id<twilight_model::id::marker::ApplicationMarker>,
    dev_guild_id: Option<twilight_model::id::Id<twilight_model::id::marker::GuildMarker>>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let commands: Vec<Command> = vec![InfoCommand::create_command().into()];
    let client = http.interaction(app_id);
    match dev_guild_id {
        Some(gid) => client.set_guild_commands(gid, &commands).await?,
        None => client.set_global_commands(&commands).await?,
    };
    Ok(())
}
```

- **Clean break policy:** `set_global_commands` / `set_guild_commands` overwrites stale legacy registrations in one call. Do **not** implement legacy `custom_id` fallbacks (`ticket:open`, `confirm:confirm`, etc.); if unknown `custom_id` interactions arrive from pre-v2 messages, answer ephemerally instructing admins to recreate panels via `/setup`.

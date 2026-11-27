# NebulosaBot — 日本語 (ja)

brand-name = Nebulosa

# あいさつ・お見送り
greeting-welcome-title = ✨ 新しい軌道を検知: { $user }
greeting-welcome-body = **{ $guild }** へようこそ。あなたのシグナルが星座に加わりました。
greeting-welcome-cta = チャンネルを見て回り、困ったときはいつでもサポートをご利用ください。
greeting-goodbye-title = 🌌 離脱シグナル: { $user }
greeting-goodbye-body = **{ $user }** が **{ $guild }** の軌道を離れました。良い星旅を。

# 設定と診断
setup-title = ⚙️ Nebulosa コントロールセンター
setup-saved = **{ $guild }** の設定をローカルに保存し、クラウド同期キューへ登録しました。
setup-locale-updated = サーバーの言語を **{ $locale }** に更新しました。
doctor-title = 🩺 Nebulosa テレメトリ診断
doctor-all-ok = Nebulosa の全システムは正常に稼働しています。
doctor-issues-found = 起動前に確認が必要な診断項目が **{ $count }** 件見つかりました。

# モデレーション
mod-warn-applied = 🛡️ **{ $user }** に警告 #{ $count } を記録しました。理由: { $reason }。
mod-unwarn-applied = ✅ **{ $user }** の最新の有効な警告を解除しました。残りの有効警告数: { $count }。
mod-mute-applied = 🛡️ **{ $user }** を **{ $duration }** ミュートしました。理由: { $reason }。
mod-unmute-applied = ✅ **{ $user }** のミュートを解除し、記録を更新しました。
mod-kick-applied = 🛡️ **{ $user }** をサーバーからキックしました。理由: { $reason }。
mod-ban-applied = 🛡️ **{ $user }** をサーバーからBANしました。理由: { $reason }。
mod-tempban-applied = 🛡️ **{ $user }** を **{ $duration }** の期限付きBANにしました。理由: { $reason }。
mod-unban-applied = ✅ ユーザー **{ $user }** のBANを解除しました。
mod-escalation-notice = ⚠️ 警告しきい値 ({ $count }) に到達したため、自動処置 **{ $action }** を実行しました。
mod-target-blocked = ❌ **{ $user }** をモデレートできません: { $reason }。ロール階層またはボット対象外を確認してください。

# チケット
ticket-panel-title = 🎫 ステラーヘルプデスク
ticket-panel-desc = 下のカテゴリを選択して、スタッフとのプライベートチャンネルを開きます。
ticket-opened = 🎫 **{ $category }** にチケット **#{ $ticket }** を作成しました。内容を詳しくご記入ください。
ticket-claimed = 🛡️ チケット **#{ $ticket }** を **{ $user }** が担当しました。
ticket-transferred = 🔄 チケット **#{ $ticket }** を **{ $user }** に引き継ぎました。
ticket-unclaimed = 🔓 チケット **#{ $ticket }** の担当を解除し、待機列に戻しました。
ticket-closed = ✅ チケット **#{ $ticket }** をクローズしてアーカイブしました。添付のトランスクリプトをご確認ください。
ticket-reopened = 🔓 チケット **#{ $ticket }** が **{ $user }** によって再開されました。
ticket-subticket-created = 🧵 親チケット **#{ $parent }** の下にサブチケット **#{ $ticket }** を作成しました。
ticket-note-added = 📝 チケット **#{ $ticket }** にスタッフ用内部メモを保存しました。
ticket-note-deleted = 🗑️ チケット **#{ $ticket }** から内部メモを削除しました。
ticket-inactive-warn = ⚠️ このチケットは **36時間** 更新がありません。12時間以内に返信がない場合は自動クローズされます。
ticket-inactive-close = ⌛ **48時間** 操作がなかったため、チケット **#{ $ticket }** を自動クローズしました。
ticket-timer-scheduled = ⏱️ **{ $duration }** 後に自動クローズを予約しました。
ticket-timer-cancelled = 🛑 チケット **#{ $ticket }** の自動クローズ予約を解除しました。

# 経済とレベル
economy-daily-claimed = 🪙 デイリー報酬を獲得: **+{ $coins } コイン** (**{ $streak }** 日連続、+{ $bonus }%)。所持数: **{ $balance }**。
economy-daily-cooldown = ⏳ デイリーコアは充電中です。あと **{ $duration }** 後に再試行してください。
economy-balance = 🪙 **{ $user }** の所持数: **{ $coins } コイン** · レベル **{ $level }** ({ $xp } XP)。
economy-rank-card = 🚀 **{ $user }** の順位 **#{ $rank }** · レベル **{ $level }** · **{ $xp } XP** · **{ $coins } コイン**。
economy-rank-unranked = 🌌 **{ $user }** はこのサーバーでまだXPを獲得していません。メッセージを送信してランキングに参加しましょう。
economy-leaderboard-title = 🏆 銀河ランキング ({ $sort }) · { $page } ページ
economy-level-up = ✨ **{ $user }** がレベル **{ $level }** に昇格しました！

# お楽しみ (/banana)
banana-normal = 🍌 **{ $user }** は **{ $length } cm** のステラーバナナを引き当てました！
banana-dorada = 🌟 1% の奇跡！ **{ $user }** が伝説の **黄金バナナ** (**{ $length } cm**) を解放しました！

# エラー案内
error-permission-denied = ❌ 権限 **{ $permission }** が不足しています。管理者に `/setup` で許可ロールを設定してもらってください。
error-invalid-input = ⚠️ 入力が無効です: { $reason }。値を修正してもう一度お試しください。
error-not-configured = ⚠️ **{ $guild }** ではこのモジュールが未設定です。`/setup` を実行して有効化してください。
error-internal = ❌ 予期しない内部エラーが発生しました。続く場合は `nebulosa doctor` を実行しログを確認してください。
error-guild-only = ⚠️ このコマンドは Discord サーバー内でのみ使用できます。
error-stale-component = ⚠️ このパネル操作は古いバージョンのものです。管理者に `/setup` で再作成してもらってください。

# /setup コントロールセンター
setup-subtitle = **{ $guild }** の言語、権限ポリシー、ロール、主要モジュールを設定します。
setup-policy-updated = 設定権限ポリシーを **{ $policy }** に更新しました。
setup-no-changes = 現在の設定を表示しています。オプション指定または下の操作で変更できます。
setup-btn-refresh = 更新
setup-btn-toggle-policy = ポリシー切替
setup-btn-doctor = 診断を実行
setup-btn-help = ヘルプガイド
setup-select-locale-placeholder = サーバー言語を選択...
setup-policy-admin-manage = 管理者またはサーバー管理権限
setup-policy-strict-admin = 管理者のみ
setup-field-locale = 言語
setup-field-policy = 設定ポリシー
setup-field-mod-role = モデレーターロール
setup-field-audit-channel = 監査チャンネル
setup-field-welcome = ウェルカム
setup-field-goodbye = お見送り
setup-field-xp = XPとレベル
setup-field-tickets = チケット保持日数
setup-field-daily = デイリー基本報酬
setup-status-enabled = 有効
setup-status-disabled = 無効
setup-status-unset = 未設定
setup-preflight-ok = ✅ Bot権限: 必須9権限がすべて有効です。
setup-preflight-warn = ⚠️ Bot権限: **{ $count }** 件の権限が不足しています: { $missing }。

# /doctor ライブ診断
doctor-subtitle = サーバー設定、ストレージ、描画エンジン、Bot権限のライブ診断結果です。
doctor-field-locale = 使用中の言語
doctor-field-db = ストレージ基盤
doctor-field-renderer = 描画エンジン
doctor-field-modules = サーバーモジュール
doctor-field-permissions = Bot権限プリフライト
doctor-renderer-webp = アニメーション WebP (PNG代替対応)
doctor-renderer-png = 静的 PNG モード
doctor-perms-all-ok = ✅ 必須9権限がすべて有効です。
doctor-perms-missing = ⚠️ 不足権限 (**{ $count }** 件): { $missing }

# /info カード
info-server-title = 🌌 サーバー概要 · { $guild }
info-user-title = ✨ メンバー情報 · { $user }
info-bot-title = 🚀 Nebulosa テレメトリ
info-field-id = ID
info-field-owner = オーナー
info-field-members = メンバー数
info-field-locale = Bot 言語
info-field-boosts = ブースト
info-field-roles = ロール数
info-field-channels = チャンネル数
info-field-joined = サーバー参加日
info-field-created = アカウント作成日
info-field-account-type = アカウント種別
info-field-highest-role = 最高ロール
info-field-bot-tag = Bot ID
info-field-shards = Gateway シャード
info-field-guilds = キャッシュ済みサーバー
info-field-storage = Dual-DB バックエンド
info-field-renderer = カードエンジン
info-field-commands = スラッシュコマンド
info-yes = はい
info-no = いいえ

# /help ガイド
help-title = ✨ Nebulosa コマンド一覧
help-subtitle = 利用可能なコアコマンドと今後のモジュールを確認できます。
help-active-badge = 有効
help-upcoming-badge = 近日公開
help-usage-label = 使い方
help-aliases-label = エイリアス
help-module-label = モジュール
help-unknown-command = ⚠️ `{ $command }` に一致するコマンドはありません。下のメニューまたは `/help` の補完をお試しください。
help-footer-tip = ヒント: `/help command:` は `es` / `en` / `ja` / `zh-CN` での入力補完に対応しています。
help-select-placeholder = モジュールまたはコマンドを選択...
help-btn-overview = 全モジュール
help-module-core = コア
help-module-config = 設定
help-module-greeting = 挨拶・お見送り
help-module-mod = モデレーション
help-module-ticket = チケット
help-module-economy = 経済とXP
help-module-fun = お楽しみ

# 挨拶とプレビュー
greeting-config-saved = **{ $guild }** の挨拶設定を更新しました。
greeting-preview-sent = 本番用パイプラインで挨拶カードのプレビューを生成しました。
greeting-disabled = このサーバーでは { $kind } メッセージが無効になっています。

# モデレーション拡張
mod-lock-applied = 🔒 { $moderator } が { $channel } をロックしました ({ $reason })。
mod-unlock-applied = 🔓 { $moderator } が { $channel } のロックを解除しました ({ $reason })。
mod-logs-title = 🛡️ モデレーション履歴 · { $user } ({ $count })
mod-logs-empty = { $user } の処罰履歴はまだありません。
mod-no-active-sanction = { $user } に有効な { $action } は見つかりませんでした。

# チケット拡張
ticket-category-saved = 🎫 チケットカテゴリ **{ $category }** を保存しました。
ticket-category-deleted = チケットカテゴリ **{ $category }** を削除しました。
ticket-category-not-found = チケットカテゴリ **{ $category }** が見つかりません。
ticket-duplicate-active = **{ $category }** には既に有効なチケット (#{ $ticket }) があります。
ticket-list-title = 🎫 チケット一覧 ({ $count })
ticket-list-empty = 条件に一致するチケットはありません。
ticket-notes-title = 📝 スタッフメモ · #{ $ticket } ({ $count })
ticket-notes-empty = チケット #{ $ticket } に内部メモはありません。
ticket-transcript-dm = 📦 **{ $guild }** のチケット #{ $ticket } の圧縮ログを添付しました。
ticket-btn-claim = 担当する
ticket-btn-unclaim = 担当解除
ticket-btn-close = 閉じる
ticket-btn-reopen = 再開する
ticket-btn-transcript = ログ保存

# お楽しみと監査
fun-dice-rolled = 🎲 d{ $sides } の出目 -> **{ $result }**
fun-8ball-answer = 🎱 コズミック8ボールの答え: **{ $answer }**
audit-log-title = 📋 監査イベント · { $action }

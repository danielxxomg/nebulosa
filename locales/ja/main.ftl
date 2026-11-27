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

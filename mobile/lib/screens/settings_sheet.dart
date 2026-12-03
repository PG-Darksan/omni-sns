import 'package:flutter/material.dart';
import '../models/gesture_models.dart';
import '../models/service_models.dart';
import 'gesture_settings_screen.dart';

class SettingsScreen extends StatefulWidget {
  const SettingsScreen({
    super.key,
    required this.settings,
    required this.onClearAllCookies,
    this.onGestureChanged,
    this.activeServiceName,
    this.activeDesktopMode,
    this.onToggleDesktopMode,
    this.accountFilterSummary,
    this.getAccountFilterSummary,
    this.onOpenAccountFilterSettings,
    this.jevSummary,
    this.getJevSummary,
    this.onOpenJevSettings,
    this.getFollowHistorySummary,
    this.onClearAllFollowHistory,
  });

  final AppSettings settings;
  final Future<void> Function() onClearAllCookies;
  final ValueChanged<MobileGestureSettings>? onGestureChanged;
  final String? activeServiceName;
  final bool? activeDesktopMode;
  final Future<void> Function(bool desktopMode)? onToggleDesktopMode;
  final String? accountFilterSummary;
  final String Function()? getAccountFilterSummary;
  final Future<void> Function()? onOpenAccountFilterSettings;
  final String? jevSummary;
  final String Function()? getJevSummary;
  final Future<void> Function()? onOpenJevSettings;
  final String Function()? getFollowHistorySummary;
  final Future<void> Function()? onClearAllFollowHistory;

  @override
  State<SettingsScreen> createState() => _SettingsScreenState();
}

class _SettingsScreenState extends State<SettingsScreen> {
  late bool _isDarkMode;
  late MobileGestureSettings _gesture;
  late bool _desktopMode;
  late bool _shareFollowHistoryAcrossAccounts;

  @override
  void initState() {
    super.initState();
    _isDarkMode = widget.settings.isDarkMode;
    _gesture = widget.settings.gesture;
    _desktopMode = widget.activeDesktopMode ?? false;
    _shareFollowHistoryAcrossAccounts =
        widget.settings.shareFollowHistoryAcrossAccounts;
  }

  void _saveAndClose() {
    Navigator.of(context).pop(
      widget.settings.copyWith(
        isDarkMode: _isDarkMode,
        gesture: _gesture,
        shareFollowHistoryAcrossAccounts: _shareFollowHistoryAcrossAccounts,
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final afSummary = widget.getAccountFilterSummary?.call() ??
        widget.accountFilterSummary ??
        'フォロー数・フォロワー数・フォロー多めで絞り込み（無料）';
    final jevSummaryText = widget.getJevSummary?.call() ??
        widget.jevSummary ??
        '自由に入力した分類に一致するアカウントのみ表示';
    final followHistorySummaryText = widget.getFollowHistorySummary?.call();

    return Scaffold(
      appBar: AppBar(
        title: const Text('アプリ設定'),
        actions: [
          TextButton(
            onPressed: _saveAndClose,
            child: const Text(
              '保存',
              style: TextStyle(fontWeight: FontWeight.bold),
            ),
          ),
        ],
      ),
      body: ListView(
        padding: const EdgeInsets.all(16),
        children: [
          SwitchListTile(
            title: const Text('ダークモード'),
            subtitle: const Text('OFFにするとライトテーマに切り替えます'),
            value: _isDarkMode,
            onChanged: (v) => setState(() => _isDarkMode = v),
          ),
          const Divider(),
          SwitchListTile(
            title: const Text('一度フォローしたユーザー履歴をアカウント間で共有'),
            subtitle: Text(
              followHistorySummaryText != null
                  ? '鍵垢への申請（不承認含む）や一度フォローした相手を色分け表示します。OFFでアカウントごとに分離\n$followHistorySummaryText'
                  : '鍵垢への申請（不承認含む）や一度フォローした相手を色分け表示します。OFFにするとアカウントごとに履歴を分離します',
            ),
            value: _shareFollowHistoryAcrossAccounts,
            onChanged: (v) =>
                setState(() => _shareFollowHistoryAcrossAccounts = v),
          ),
          if (widget.onClearAllFollowHistory != null)
            ListTile(
              dense: true,
              leading: const Icon(
                Icons.history_toggle_off,
                color: Colors.purpleAccent,
              ),
              title: const Text('フォロー済み履歴をすべて消去'),
              subtitle: Text(followHistorySummaryText ?? '記録済みのフォロー履歴をリセットします'),
              onTap: () async {
                final ok = await showDialog<bool>(
                  context: context,
                  builder: (ctx) => AlertDialog(
                    title: const Text('フォロー済み履歴をすべて消去しますか？'),
                    content: const Text(
                      '全アカウントで記録された「一度フォロー／申請した相手」の履歴を消去します。\n※ この操作は取り消せません。',
                    ),
                    actions: [
                      TextButton(
                        onPressed: () => Navigator.of(ctx).pop(false),
                        child: const Text('キャンセル'),
                      ),
                      FilledButton(
                        style: FilledButton.styleFrom(
                          backgroundColor: Colors.redAccent,
                        ),
                        onPressed: () => Navigator.of(ctx).pop(true),
                        child: const Text('消去する'),
                      ),
                    ],
                  ),
                );
                if (ok == true) {
                  await widget.onClearAllFollowHistory!();
                  if (mounted) setState(() {});
                  if (context.mounted) {
                    ScaffoldMessenger.of(context).showSnackBar(
                      const SnackBar(content: Text('すべてのフォロー履歴を消去しました')),
                    );
                  }
                }
              },
            ),
          if (widget.onToggleDesktopMode != null) ...[
            const Divider(),
            SwitchListTile(
              title: Text(
                widget.activeServiceName != null
                    ? 'PC版サイトで表示（${widget.activeServiceName}）'
                    : 'PC版サイトで表示',
              ),
              subtitle: const Text('現在のアカウントをデスクトップ版レイアウトで読み込みます'),
              value: _desktopMode,
              onChanged: (v) async {
                setState(() => _desktopMode = v);
                await widget.onToggleDesktopMode!(v);
              },
            ),
          ],
          if (widget.onOpenAccountFilterSettings != null) ...[
            const Divider(),
            ListTile(
              title: const Text('アカウント条件フィルタ（F / FW）'),
              subtitle: Text(afSummary),
              trailing: const Icon(Icons.chevron_right),
              onTap: () async {
                await widget.onOpenAccountFilterSettings!();
                if (mounted) setState(() {});
              },
            ),
          ],
          if (widget.onOpenJevSettings != null) ...[
            const Divider(),
            ListTile(
              title: const Text('Jev 分類フィルタ設定'),
              subtitle: Text(jevSummaryText),
              trailing: const Icon(Icons.chevron_right),
              onTap: () async {
                await widget.onOpenJevSettings!();
                if (mounted) setState(() {});
              },
            ),
          ],
          const Divider(),
          ListTile(
            title: const Text('タッチジェスチャー設定'),
            subtitle: Text(
              _gesture.enabled
                  ? '有効 · 12方向ボード＆連続スクロール'
                  : '無効 · タップして設定を開く',
            ),
            trailing: const Icon(Icons.chevron_right),
            onTap: () async {
              await Navigator.of(context).push<void>(
                MaterialPageRoute(
                  builder: (_) => GestureSettingsScreen(
                    initialSettings: _gesture,
                    onChanged: (next) {
                      if (mounted) {
                        setState(() => _gesture = next);
                      } else {
                        _gesture = next;
                      }
                      widget.onGestureChanged?.call(next);
                    },
                  ),
                ),
              );
            },
          ),
          const Divider(),
          ListTile(
            title: const Text(
              'すべてのWebログイン情報・Cookieを消去',
              style: TextStyle(color: Colors.redAccent),
            ),
            subtitle: const Text('全サービスのCookieをリセットします'),
            onTap: () async {
              final ok = await showDialog<bool>(
                context: context,
                builder: (ctx) => AlertDialog(
                  title: const Text('全Cookieを削除しますか？'),
                  content: const Text(
                    'アプリ内WebViewのすべてのサービスからログアウトされます。',
                  ),
                  actions: [
                    TextButton(
                      onPressed: () => Navigator.of(ctx).pop(false),
                      child: const Text('キャンセル'),
                    ),
                    FilledButton(
                      onPressed: () => Navigator.of(ctx).pop(true),
                      child: const Text('削除する'),
                    ),
                  ],
                ),
              );
              if (ok == true) {
                await widget.onClearAllCookies();
                if (context.mounted) {
                  ScaffoldMessenger.of(context).showSnackBar(
                    const SnackBar(content: Text('すべてのCookieを消去しました')),
                  );
                }
              }
            },
          ),
          const SizedBox(height: 24),
          FilledButton(
            onPressed: _saveAndClose,
            child: const Text('設定を保存して閉じる'),
          ),
        ],
      ),
    );
  }
}

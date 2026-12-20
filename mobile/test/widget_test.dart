import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:omni_sns_mobile/models/follow_history.dart';
import 'package:omni_sns_mobile/models/gesture_models.dart';
import 'package:omni_sns_mobile/models/service_models.dart';
import 'package:omni_sns_mobile/screens/catalog_sheet.dart';
import 'package:omni_sns_mobile/screens/gesture_settings_screen.dart';
import 'package:omni_sns_mobile/screens/home_screen.dart';
import 'package:omni_sns_mobile/screens/settings_sheet.dart';
import 'package:omni_sns_mobile/services/app_store.dart';
import 'package:omni_sns_mobile/services/follow_sync_service.dart';
import 'package:omni_sns_mobile/services/jev_service.dart';
import 'package:omni_sns_mobile/services/local_judge.dart';
import 'package:omni_sns_mobile/services/omni_webview.dart';
import 'package:omni_sns_mobile/widgets/gesture_overlay.dart';
import 'package:shared_preferences/shared_preferences.dart';

Future<LocalJudge> _loadTestJudge() async =>
    LocalJudge.fromJson(File('assets/name_gender_dict.json').readAsStringSync());

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('catalog.json loads all 44 free-messaging services and 5 categories', () async {
    final store = AppStore();
    final data = await store.loadCatalog();

    expect(data.categories.length, 5);
    expect(data.services.length, 44);
    for (final removed in [
      'x',
      'pairs',
      'with',
      'tapple',
      'omiai',
      'marrish',
      'ange',
      'youbride',
      'bridalnet',
      'tokyo-calendar-date',
      'match',
      'grindr',
      'happymail',
      'wakuwaku',
      'pcmax',
      'ikukuru',
      'meetup',
    ]) {
      expect(data.services.any((s) => s.id == removed), isFalse);
    }
    expect(
      data.services.where((s) => s.category == 'matching-global').length,
      5,
    );
    for (final svc in data.services) {
      expect(normalizeServiceUrl(svc.url)?.startsWith('https://'), isTrue);
    }
    final threads = data.services.firstWhere((s) => s.id == 'threads');
    expect(threads.url, 'https://www.threads.com/');
  });

  test('isHttpOrHttpsUrl rejects blank/error/non-http URLs', () {
    expect(isHttpOrHttpsUrl('https://www.threads.com/'), isTrue);
    expect(isHttpOrHttpsUrl('http://example.com/path'), isTrue);
    expect(isHttpOrHttpsUrl('about:blank'), isFalse);
    expect(isHttpOrHttpsUrl('chrome-error://chromewebdata/'), isFalse);
    expect(isHttpOrHttpsUrl('javascript:alert(1)'), isFalse);
    expect(isHttpOrHttpsUrl(''), isFalse);
    expect(isHttpOrHttpsUrl(null), isFalse);
  });

  test('AppStore migrates legacy threads.net URL to threads.com preserving profile', () async {
    SharedPreferences.setMockInitialValues({
      'omnisns_instances_v1': jsonEncode([
        {
          'instanceId': 'svc-threads-default',
          'serviceId': 'threads',
          'name': 'Threads',
          'accountLabel': 'メイン',
          'profileName': 'omnisns_svc-threads-default',
          'category': 'major-sns',
          'url': 'https://www.threads.net/',
          'colorHex': '#18181B',
          'badge': 'TH',
          'notificationsEnabled': true,
          'order': 0,
        },
      ]),
    });

    final store = AppStore();
    final catalog = await store.loadCatalog();
    final (_, instances) = await store.loadState(catalog.services);

    expect(instances.length, 1);
    expect(instances.first.url, 'https://www.threads.com/');
    expect(instances.first.profileName, 'omnisns_svc-threads-default');
  });

  test('OmniWebViewController reload queues fallback before attach and passes fallbackUrl after attach', () async {
    final calls = <MethodCall>[];
    const channel = MethodChannel('com.pgdarksan.omnisns/webview_99');
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(channel, (call) async {
      calls.add(call);
      return null;
    });
    addTearDown(() {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(channel, null);
    });

    final ctrl = OmniWebViewController(
      initialUrl: 'https://www.threads.com/',
      profileName: 'omnisns_threads',
      userAgent: buildMobileUserAgent(),
    );

    // 未アタッチ時の reload は破棄されず、アタッチ時に loadUrl として確実に実行される
    await ctrl.reload(fallbackUrl: 'https://www.threads.com/@user');
    ctrl.attachPlatformView(99);
    await Future<void>.delayed(Duration.zero);

    expect(calls.length, 1);
    expect(calls.first.method, 'loadUrl');
    expect((calls.first.arguments as Map)['url'], 'https://www.threads.com/@user');

    // アタッチ後の reload は fallbackUrl 付きでネイティブ reload を呼ぶ
    await ctrl.reload(fallbackUrl: 'https://www.threads.com/@user/post/1');
    expect(calls.length, 2);
    expect(calls[1].method, 'reload');
    expect(
      (calls[1].arguments as Map)['fallbackUrl'],
      'https://www.threads.com/@user/post/1',
    );

    ctrl.dispose();
  });

  test('OmniWebViewController auto-loads at creation, restores last URL on re-creation, and parses open-new-tab activate', () async {
    final calls = <MethodCall>[];
    const channel = MethodChannel('com.pgdarksan.omnisns/webview_98');
    const channel2 = MethodChannel('com.pgdarksan.omnisns/webview_97');
    for (final ch in [channel, channel2]) {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(ch, (call) async {
        calls.add(call);
        return null;
      });
    }
    addTearDown(() {
      for (final ch in [channel, channel2]) {
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
            .setMockMethodCallHandler(ch, null);
      }
    });

    final opened = <(String, bool)>[];
    final ctrl = OmniWebViewController(
      initialUrl: 'https://www.instagram.com/',
      profileName: 'omnisns_instagram',
      userAgent: buildMobileUserAgent(),
      onOpenNewTab: (url, activate) => opened.add((url, activate)),
    );

    // 初回生成時は初期 URL をネイティブ生成パラメータで読み込み、アタッチ後に重複 loadUrl しない
    expect(ctrl.takeCreationLoadUrl(), 'https://www.instagram.com/');
    ctrl.attachPlatformView(98);
    await Future<void>.delayed(Duration.zero);
    expect(calls.where((c) => c.method == 'loadUrl'), isEmpty);

    // 閲覧中の URL を記憶し、PlatformView が再生成された場合はその URL で自動復元する
    final codec = const StandardMethodCodec();
    Future<void> sendNative(String ch, String method, Map<String, dynamic> args) async {
      final completer = Completer<void>();
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.handlePlatformMessage(
        ch,
        codec.encodeMethodCall(MethodCall(method, args)),
        (_) => completer.complete(),
      );
      await completer.future;
    }

    await sendNative(channel.name, 'onPageFinished', {
      'url': 'https://www.instagram.com/someone/',
      'title': 'someone',
      'canGoBack': true,
      'canGoForward': false,
      'hadError': false,
    });
    expect(ctrl.takeCreationLoadUrl(), 'https://www.instagram.com/someone/');

    // F/FW バッジのタップは activate=true、長押しは activate=false（未指定）として渡される
    await sendNative(channel.name, 'onOpenNewTab', {
      'url': 'https://www.instagram.com/foo/',
      'activate': true,
    });
    await sendNative(channel.name, 'onOpenNewTab', {'url': 'https://www.instagram.com/bar/'});
    expect(opened, [
      ('https://www.instagram.com/foo/', true),
      ('https://www.instagram.com/bar/', false),
    ]);

    ctrl.attachPlatformView(97);
    ctrl.dispose();
    expect(ctrl.takeCreationLoadUrl(), isNull);
  });

  testWidgets('OmniWebViewController reloads an active tab only when the native view never starts loading', (tester) async {
    final calls = <MethodCall>[];
    const channel = MethodChannel('com.pgdarksan.omnisns/webview_96');
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(channel, (call) async {
      calls.add(call);
      return null;
    });
    addTearDown(() {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(channel, null);
    });

    final ctrl = OmniWebViewController(
      initialUrl: 'https://bsky.app/',
      profileName: 'omnisns_bluesky',
      userAgent: buildMobileUserAgent(),
      initiallyActive: true,
    );
    ctrl.takeCreationLoadUrl();
    ctrl.attachPlatformView(96);
    await tester.pump(const Duration(milliseconds: 2600));
    expect(calls.where((c) => c.method == 'reload').length, 1);

    // 読み込みイベントを受信済みなら、再度アクティブ化しても余計な再読み込みはしない
    await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
      channel.name,
      const StandardMethodCodec().encodeMethodCall(
        const MethodCall('onProgress', {'progress': 30}),
      ),
      (_) {},
    );
    await ctrl.setActive(false);
    await ctrl.setActive(true);
    await tester.pump(const Duration(milliseconds: 2600));
    expect(calls.where((c) => c.method == 'reload').length, 1);
    ctrl.dispose();
  });

  test('TabRuntimeState.sameVisualState ignores progress-only changes for hidden tabs', () {
    const base = TabRuntimeState(currentUrl: 'https://x.com/', title: 'X', progress: 10, isLoading: true);
    final progressed = base.copyWith(progress: 60);
    expect(base.sameVisualState(progressed), isFalse);
    expect(base.sameVisualState(progressed, includeProgress: false), isTrue);
    expect(base.sameVisualState(base.copyWith(isLoading: false), includeProgress: false), isFalse);
    expect(base.sameVisualState(base.copyWith(title: 'Y'), includeProgress: false), isFalse);
  });

  testWidgets('HomeScreen header reload, collapse toggle, and follow counter work cleanly', (tester) async {
    SharedPreferences.setMockInitialValues({});
    const mgrChannel = MethodChannel('com.pgdarksan.omnisns/webview_manager');
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(mgrChannel, (call) async {
      if (call.method == 'isMultiProfileSupported') return true;
      return true;
    });
    addTearDown(() {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(mgrChannel, null);
    });

    await tester.pumpWidget(
      MaterialApp(
        home: HomeScreen(
          store: AppStore(),
          onThemeChanged: (_) {},
        ),
      ),
    );
    await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 100)));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    // ヘッダーに Gmail ボタン・再読み込みボタン・折り畳みボタンが表示される
    final gmailBtn = find.byKey(const ValueKey('header-gmail-button'));
    expect(gmailBtn, findsOneWidget);
    // Gmail ボタンをタップすると外部ブラウザではなくアプリ内 Gmail バーが開く
    await tester.tap(gmailBtn);
    await tester.pump();
    expect(find.byKey(const ValueKey('inapp-gmail-bar')), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('gmail-back-to-sns-button')));
    await tester.pump();
    expect(find.byKey(const ValueKey('inapp-gmail-bar')), findsNothing);

    final reloadBtn = find.byKey(const ValueKey('header-reload-button'));
    expect(reloadBtn, findsOneWidget);
    expect(find.byTooltip('再読み込み'), findsOneWidget);
    await tester.tap(reloadBtn);
    await tester.pump();

    // フォロー回数チップをタップして +1 / -1 できる
    final followChip = find.byKey(const ValueKey('follow-counter-chip'));
    expect(followChip, findsOneWidget);
    await tester.tap(followChip);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 250));
    expect(find.byKey(const ValueKey('follow-sheet-today')), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('follow-sheet-inc')));
    await tester.pump();
    expect(find.text('1'), findsAtLeastNWidgets(2));
    Navigator.of(tester.element(find.byKey(const ValueKey('follow-sheet-today')))).pop();
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 250));

    // ヘッダーを折り畳んでも Gmail・再読み込みボタン・展開ボタンが押せる
    await tester.tap(find.byKey(const ValueKey('header-collapse-button')));
    await tester.pump();
    expect(find.byKey(const ValueKey('collapsed-header-bar')), findsOneWidget);
    expect(find.byKey(const ValueKey('collapsed-jev-filter-chip')), findsOneWidget);
    expect(find.byKey(const ValueKey('header-gmail-button')), findsOneWidget);
    expect(find.byKey(const ValueKey('header-reload-button')), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('header-expand-button')));
    await tester.pump();
    expect(find.byKey(const ValueKey('collapsed-header-bar')), findsNothing);

    // ヘッダーに「分類:女の子」のような長いラベルや URL が貼り付いていないこと
    expect(find.textContaining('分類:'), findsNothing);
    expect(find.textContaining('https://'), findsNothing);
    expect(find.byKey(const ValueKey('jev-filter-chip')), findsOneWidget);
  });

  test('Follow count daily rollover, delta, reset, and headerCollapsed roundtrip work cleanly', () {
    final day1 = DateTime(2026, 11, 22);
    final day2 = DateTime(2026, 11, 23);
    const base = ServiceInstance(
      instanceId: 'svc-threads-default',
      serviceId: 'threads',
      name: 'Threads',
      category: 'major-sns',
      url: 'https://www.threads.com/',
      colorHex: '#18181B',
      badge: 'TH',
      notificationsEnabled: true,
      order: 0,
    );

    final after2 = base.withFollowDelta(1, day1).withFollowDelta(1, day1);
    expect(after2.effectiveFollowCountToday(day1), 2);
    expect(after2.followCountTotal, 2);
    // 翌日になると「今日」は自動で0、累計は維持
    expect(after2.effectiveFollowCountToday(day2), 0);
    final nextDay = after2.withFollowDelta(1, day2);
    expect(nextDay.effectiveFollowCountToday(day2), 1);
    expect(nextDay.followCountTotal, 3);

    final resetToday = nextDay.withFollowReset(resetTotal: false, now: day2);
    expect(resetToday.effectiveFollowCountToday(day2), 0);
    expect(resetToday.followCountTotal, 3);

    final resetAll = nextDay.withFollowReset(resetTotal: true, now: day2);
    expect(resetAll.effectiveFollowCountToday(day2), 0);
    expect(resetAll.followCountTotal, 0);

    const settings = AppSettings(
      isDarkMode: true,
      activeInstanceId: 'svc-threads-default',
      isBottomTabsCollapsed: true,
      isHeaderCollapsed: true,
    );
    final restored = AppSettings.fromJson(settings.toJson());
    expect(restored.isHeaderCollapsed, isTrue);
    expect(restored.isBottomTabsCollapsed, isTrue);
  });

  test('URL normalization, mobile-only UA, unread parsing, profile migration, and settings work cleanly', () {
    expect(normalizeServiceUrl('tinder.com'), 'https://tinder.com');
    expect(normalizeServiceUrl('javascript:alert(1)'), isNull);

    final mobileUa = buildMobileUserAgent();
    expect(mobileUa.contains('; wv)'), isFalse);
    expect(mobileUa.contains('Mobile Safari'), isTrue);
    expect(mobileUa.contains('Windows NT'), isFalse);

    expect(parseUnreadCountFromTitle('(5) Bluesky / Messages'), 5);
    expect(parseUnreadCountFromTitle('(99+) Instagram'), 99);
    expect(parseUnreadCountFromTitle('• Slack'), 1);
    expect(parseUnreadCountFromTitle('Report (2026)'), 0);

    const ig1 = ServiceInstance(
      instanceId: 'svc-ig-1',
      serviceId: 'instagram',
      name: 'Instagram',
      category: 'major-sns',
      url: 'https://www.instagram.com/direct/inbox/',
      colorHex: '#E1306C',
      badge: 'IG',
      notificationsEnabled: true,
      order: 0,
    );
    const ig2 = ServiceInstance(
      instanceId: 'svc-ig-2',
      serviceId: 'instagram',
      name: 'Instagram',
      accountLabel: 'サブ垢',
      category: 'major-sns',
      url: 'https://www.instagram.com/direct/inbox/',
      colorHex: '#E1306C',
      badge: 'IG',
      notificationsEnabled: true,
      order: 1,
    );
    expect(serviceGroupKey(ig1), 'instagram');
    expect(serviceGroupKey(ig2), 'instagram');
    expect(accountDisplayLabel(ig1, 0, baseServiceName: 'Instagram'), 'メイン');
    expect(accountDisplayLabel(ig2, 1, baseServiceName: 'Instagram'), 'サブ垢');
    expect(nextDefaultAccountLabel(['メイン', 'サブ垢']), 'アカウント 3');

    // レガシーデータ移行: 1つ目は Default を維持し、2つ目以降は独立プロファイルを割り当てる
    final migrated = assignProfilesForMigration([ig1, ig2]);
    expect(migrated[0].profileName, defaultWebViewProfileName);
    expect(migrated[1].profileName, makeProfileNameForInstance('svc-ig-2'));
    expect(migrated[0].effectiveProfileName != migrated[1].effectiveProfileName, isTrue);

    // 下部タブ折り畳み設定の永続化ラウンドトリップ
    const settings = AppSettings(
      isDarkMode: false,
      activeInstanceId: 'svc-ig-1',
      isBottomTabsCollapsed: true,
    );
    final restored = AppSettings.fromJson(settings.toJson());
    expect(restored.isDarkMode, isFalse);
    expect(restored.activeInstanceId, 'svc-ig-1');
    expect(restored.isBottomTabsCollapsed, isTrue);
  });

  testWidgets('CatalogScreen hides add-another-account UI when multi-profile is unsupported', (tester) async {
    const svc = CatalogService(
      id: 'instagram',
      name: 'Instagram',
      aliases: ['ig'],
      category: 'major-sns',
      url: 'https://www.instagram.com/direct/inbox/',
      homeUrl: 'https://www.instagram.com/',
      colorHex: '#E1306C',
      badge: 'IG',
      description: 'Instagram DM',
    );
    const existing = ServiceInstance(
      instanceId: 'svc-instagram-default',
      serviceId: 'instagram',
      name: 'Instagram',
      accountLabel: 'メイン',
      profileName: 'omnisns_svc-instagram-default',
      category: 'major-sns',
      url: 'https://www.instagram.com/direct/inbox/',
      colorHex: '#E1306C',
      badge: 'IG',
      notificationsEnabled: true,
      order: 0,
    );

    await tester.pumpWidget(
      const MaterialApp(
        home: CatalogScreen(
          categories: [
            CategoryMeta(
              id: 'major-sns',
              label: 'メジャーSNS',
              description: '',
            ),
          ],
          catalog: [svc],
          existingInstances: [existing],
          multiProfileSupported: false,
        ),
      ),
    );
    expect(find.text('＋別垢'), findsNothing);
    expect(find.text('Instagram DM'), findsNothing);
    expect(find.text('開く'), findsOneWidget);

    await tester.pumpWidget(
      const MaterialApp(
        home: CatalogScreen(
          categories: [
            CategoryMeta(
              id: 'major-sns',
              label: 'メジャーSNS',
              description: '',
            ),
          ],
          catalog: [svc],
          existingInstances: [existing],
          multiProfileSupported: true,
        ),
      ),
    );
    expect(find.text('＋別垢'), findsOneWidget);
    expect(find.text('Instagram DM'), findsNothing);
  });

  test('FollowSyncLedger CRDT merges PC and Android JSON cleanly and supports time-window counts & shared sync', () {
    const today = '2026-11-23';
    const baseNow = 1795400000;
    // Rust 側から届く JSON 形式（タイムスタンプ配列＋レガシー互換）を読み込めることを検証
    final pcJson = jsonDecode('''
    {
      "version": 1,
      "accounts": {
        "instagram:darksan560": {
          "date": "2026-11-23",
          "resetEpoch": 0,
          "totalResetEpoch": 0,
          "devices": {
            "win-aaaa": {
              "today": 3,
              "total": 35,
              "todayEpoch": 0,
              "totalEpoch": 0,
              "updatedAt": ${baseNow - 100},
              "followEvents": [${baseNow - 7200}, ${baseNow - 1800}, ${baseNow - 600}]
            }
          },
          "snsFollowing": 180,
          "snsFollowers": 420,
          "snsUpdatedAt": ${baseNow - 100}
        }
      }
    }
    ''') as Map<String, dynamic>;

    final pcLedger = FollowSyncLedger.fromJson(pcJson);
    final androidLedger = FollowSyncLedger(
      accounts: {
        'instagram:darksan560': AccountFollowLedger(
          date: today,
          devices: {
            'and-bbbb': DeviceFollowEntry(
              today: 2,
              total: 19,
              todayEpoch: 0,
              totalEpoch: 0,
              updatedAt: baseNow - 50,
              followEvents: [baseNow - 10800, baseNow - 300],
            ),
          },
          snsFollowing: 187,
          snsFollowers: 425,
          snsUpdatedAt: baseNow - 50,
        ),
      },
    );

    expect(androidLedger.mergeFrom(pcLedger, today), isTrue);
    expect(androidLedger.mergeFrom(pcLedger, today), isFalse);

    final acc = androidLedger.accounts['instagram:darksan560']!;
    // 24時間ウィンドウでは 3 + 2 = 5、1時間ウィンドウでは 2 + 1 = 3
    expect(acc.effectiveWindowFollowCount(baseNow, 24), 5);
    expect(acc.effectiveWindowFollowCount(baseNow, 1), 3);
    expect(acc.snsFollowing, 187);
    expect(acc.snsFollowers, 425);

    // インスタンスへの時間ウィンドウ投影
    const ig = ServiceInstance(
      instanceId: 'svc-ig',
      serviceId: 'instagram',
      name: 'Instagram',
      category: 'major-sns',
      url: 'https://www.instagram.com/direct/inbox/',
      colorHex: '#E1306C',
      badge: 'IG',
      notificationsEnabled: true,
      order: 0,
      detectedHandle: 'darksan560',
    );
    final (projected24, changed24) = projectLedgerToInstances(
      [ig],
      androidLedger,
      today,
      windowHours: 24,
      nowSecs: baseNow,
    );
    expect(changed24, isTrue);
    expect(projected24.first.followCountToday, 5);
    expect(projected24.first.snsFollowingCount, 187);
    expect(projected24.first.snsFollowersCount, 425);

    final (projected1h, changed1h) = projectLedgerToInstances(
      projected24,
      androidLedger,
      today,
      windowHours: 1,
      nowSecs: baseNow,
    );
    expect(changed1h, isTrue);
    expect(projected1h.first.followCountToday, 3);

    // PC ⇄ スマホ 設定コピー文字列の往復
    final encoded = encodeSharedSyncConfig('ghp_testToken123', 'gist_abc456');
    final decoded = parseSharedSyncConfig(encoded);
    expect(decoded, isNotNull);
    expect(decoded!.token, 'ghp_testToken123');
    expect(decoded.gistId, 'gist_abc456');
    expect(parseSharedSyncConfig('invalid'), isNull);
  });

  test('Unfollow count rollover/reset, Threads-to-Instagram counter switch, and mobile gestures work cleanly', () {
    final day1 = DateTime(2026, 11, 22);
    final day2 = DateTime(2026, 11, 23);
    const threads = ServiceInstance(
      instanceId: 'svc-threads-1',
      serviceId: 'threads',
      name: 'Threads',
      accountLabel: 'メイン',
      category: 'major-sns',
      url: 'https://www.threads.com/',
      colorHex: '#18181B',
      badge: 'TH',
      notificationsEnabled: true,
      order: 0,
      followCountToday: 12,
      followCountTotal: 40,
      followCountDate: '2026-11-23',
      detectedHandle: 'darksan',
    );
    const ig = ServiceInstance(
      instanceId: 'svc-ig-1',
      serviceId: 'instagram',
      name: 'Instagram',
      accountLabel: 'メイン',
      category: 'major-sns',
      url: 'https://www.instagram.com/direct/inbox/',
      colorHex: '#E1306C',
      badge: 'IG',
      notificationsEnabled: true,
      order: 1,
      followCountToday: 3,
      followCountTotal: 15,
      followCountDate: '2026-11-23',
      detectedHandle: 'darksan',
    );

    // アンフォローカウント増減・日次ロールオーバー・リセット
    final uf2 = ig.withUnfollowDelta(1, day1).withUnfollowDelta(1, day1);
    expect(uf2.effectiveUnfollowCountToday(day1), 2);
    expect(uf2.unfollowCountTotal, 2);
    expect(uf2.effectiveUnfollowCountToday(day2), 0);
    final ufResetToday = uf2.withUnfollowDelta(1, day2).withUnfollowReset(resetTotal: false, now: day2);
    expect(ufResetToday.effectiveUnfollowCountToday(day2), 0);
    expect(ufResetToday.unfollowCountTotal, 3);

    // Threadsタブ内でInstagram URLを開いたらInstagramインスタンスへ切替（Threadsの12を引き継がない）
    expect(detectPlatformServiceFromUrl('https://www.instagram.com/alice/'), 'instagram');
    final resolvedIg = resolveCounterTargetInstance(
      source: threads,
      instances: [threads, ig],
      currentUrl: 'https://www.instagram.com/alice/',
    );
    expect(resolvedIg?.instanceId, 'svc-ig-1');
    expect(resolvedIg?.followCountToday, 3);

    // Instagramインスタンス未登録時はThreadsを返さず null を返す
    final resolvedMissing = resolveCounterTargetInstance(
      source: threads,
      instances: [threads],
      currentUrl: 'https://www.instagram.com/alice/',
    );
    expect(resolvedMissing, isNull);

    // 12方向ジェスチャー認識エンジン
    final path = GesturePath();
    path.reset(const Offset(200, 200));
    path.push(const Offset(160, 200));
    expect(path.shape, 'L');
    path.push(const Offset(160, 150));
    expect(path.shape, 'LU');
    // 180度逆戻りまたは3方向目はキャンセル
    path.push(const Offset(160, 210));
    expect(path.invalidated, isTrue);
    expect(path.shape, '');

    // 設定ラウンドトリップ
    final gSettings = const MobileGestureSettings(
      enabled: true,
      triggerSide: 'both',
      tremor: 14,
      handleXFraction: 0.12,
      handleYFraction: 0.72,
    );
    final appSettings = AppSettings(gesture: gSettings);
    final restored = AppSettings.fromJson(appSettings.toJson());
    expect(restored.gesture.enabled, isTrue);
    expect(restored.gesture.triggerSide, 'both');
    expect(restored.gesture.tremor, 14);
    expect(restored.gesture.actionFor('DL'), 'toggle-gmail');
  });

  testWidgets('GestureSettingsScreen renders 16-direction board (including diagonals) and updates toggle', (tester) async {
    MobileGestureSettings? latest;
    await tester.pumpWidget(
      MaterialApp(
        home: GestureSettingsScreen(
          initialSettings: const MobileGestureSettings(),
          onChanged: (next) => latest = next,
        ),
      ),
    );
    expect(find.text('タッチジェスチャー設定'), findsOneWidget);
    expect(find.byKey(const ValueKey('gesture-card-L')), findsOneWidget);
    await tester.scrollUntilVisible(
      find.byKey(const ValueKey('gesture-card-NW')),
      200,
      scrollable: find.byType(Scrollable).first,
    );
    expect(find.byKey(const ValueKey('gesture-card-NW')), findsOneWidget);
    expect(find.byKey(const ValueKey('gesture-card-SE')), findsOneWidget);
    await tester.scrollUntilVisible(
      find.byKey(const ValueKey('gesture-card-DL')),
      200,
      scrollable: find.byType(Scrollable).first,
    );
    expect(find.byKey(const ValueKey('gesture-card-DL')), findsOneWidget);

    await tester.scrollUntilVisible(
      find.byKey(const ValueKey('gesture-enabled-switch')),
      -300,
      scrollable: find.byType(Scrollable).first,
    );
    await tester.drag(find.byType(Scrollable).first, const Offset(0, 200));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('gesture-enabled-switch')));
    await tester.pump();
    expect(latest?.enabled, isFalse);
  });

  test('CRDT guards far-future dates, timezone +1d skew, same-timestamp tie-break, and cross-site handle isolation', () {
    const today = '2026-11-23';

    // 1. 遠未来日付や破損日付によるレジャー汚染を拒否
    final local = AccountFollowLedger(
      date: today,
      devices: {
        'and-1': DeviceFollowEntry(today: 4, total: 10, updatedAt: 100),
      },
    );
    final poisoned = AccountFollowLedger(
      date: '9999-12-31',
      devices: {
        'win-evil': DeviceFollowEntry(today: 99, total: 99, updatedAt: 200),
      },
    );
    local.mergeFrom(poisoned, today);
    expect(local.date, today);
    expect(local.effectiveCounts(today), (4, 109));

    // 2. +1日タイムゾーン差でも当日分が 0 に凍結されない
    final tzAhead = AccountFollowLedger(
      date: '2026-11-24',
      devices: {
        'win-jp': DeviceFollowEntry(today: 5, total: 20, updatedAt: 300),
      },
    );
    local.mergeFrom(tzAhead, today);
    expect(local.date, '2026-11-24');
    expect(local.effectiveCounts(today), (5, 129));
    // さらに翌日（2026-11-25）にはロールオーバーで 0
    expect(local.effectiveCounts('2026-11-25'), (0, 129));

    // 3. 同一秒 updatedAt 衝突時はフィールド単位の最大値で結合し他フィールドを後退させない
    final tieA = AccountFollowLedger(
      date: today,
      devices: {
        'and-1': DeviceFollowEntry(
          today: 5,
          total: 10,
          unfollowToday: 1,
          unfollowTotal: 2,
          updatedAt: 500,
        ),
      },
    );
    final tieB = AccountFollowLedger(
      date: today,
      devices: {
        'and-1': DeviceFollowEntry(
          today: 3,
          total: 10,
          unfollowToday: 4,
          unfollowTotal: 6,
          updatedAt: 500,
        ),
      },
    );
    tieA.mergeFrom(tieB, today);
    expect(tieA.devices['and-1']!.today, 5);
    expect(tieA.devices['and-1']!.unfollowToday, 4);
    expect(tieA.devices['and-1']!.unfollowTotal, 6);

    // 4. クロスサイトで別ハンドル候補のみ存在するときは誤帰属せず null
    const threadsAlice = ServiceInstance(
      instanceId: 'svc-th-alice',
      serviceId: 'threads',
      name: 'Threads',
      category: 'major-sns',
      url: 'https://www.threads.com/',
      colorHex: '#18181B',
      badge: 'TH',
      notificationsEnabled: true,
      order: 0,
      detectedHandle: 'alice',
    );
    const igBob = ServiceInstance(
      instanceId: 'svc-ig-bob',
      serviceId: 'instagram',
      name: 'Instagram',
      category: 'major-sns',
      url: 'https://www.instagram.com/',
      colorHex: '#E1306C',
      badge: 'IG',
      notificationsEnabled: true,
      order: 1,
      detectedHandle: 'bob',
    );
    final crossResolved = resolveCounterTargetInstance(
      source: threadsAlice,
      instances: [threadsAlice, igBob],
      currentUrl: 'https://www.instagram.com/alice/',
    );
    expect(crossResolved, isNull);
  });

  test('FollowSyncService validators reject injection, fail closed on corrupt JSON, and never leak PAT', () {
    expect(isValidGitHubToken('ghp_validToken123456'), isTrue);
    expect(isValidGitHubToken('ghp_bad\r\nX-Inject: 1'), isFalse);
    expect(isValidGitHubToken('ghp_has space'), isFalse);
    expect(isValidGistId(''), isTrue);
    expect(isValidGistId('gist_abc-123'), isTrue);
    expect(isValidGistId('../users/me'), isFalse);
    expect(isValidGistId('abc?query=1'), isFalse);

    expect(
      parseSharedSyncConfig('OMNISNS_SYNC_V1:{"token":"ghp_a\\r\\nb","gistId":"abc"}'),
      isNull,
    );
    expect(
      parseSharedSyncConfig('OMNISNS_SYNC_V1:{"token":"ghp_valid","gistId":"../evil"}'),
      isNull,
    );

    expect(
      () => FollowSyncService.parseRemoteLedgerStrict('{corrupt json'),
      throwsA(isA<SyncUserException>()),
    );
    expect(
      () => FollowSyncService.parseRemoteLedgerStrict('[1, 2, 3]'),
      throwsA(isA<SyncUserException>()),
    );

    final safeMsg = formatSafeSyncError(
      const FormatException('Invalid header Bearer ghp_SUPER_SECRET_TOKEN_999'),
    );
    expect(safeMsg.contains('ghp_SUPER_SECRET_TOKEN_999'), isFalse);
  });

  test('AppStore preserves valid instances on per-item corruption and backs up broken JSON without wiping key', () async {
    SharedPreferences.setMockInitialValues({
      'omnisns_instances_v1': jsonEncode([
        {
          'instanceId': 'svc-ig-ok',
          'serviceId': 'instagram',
          'name': 'Instagram',
          'category': 'major-sns',
          'url': 'https://www.instagram.com/',
          'colorHex': '#E1306C',
          'badge': 'IG',
          'notificationsEnabled': true,
          'order': 0,
        },
        'corrupt-non-map-entry',
      ]),
    });

    final store = AppStore();
    final catalog = await store.loadCatalog();
    final (_, partialInstances) = await store.loadState(catalog.services);
    expect(partialInstances.length, 1);
    expect(partialInstances.first.instanceId, 'svc-ig-ok');

    // トップレベル破損時はバックアップ保存し、元のキーを自動上書きしない
    const brokenRaw = '{not valid json';
    SharedPreferences.setMockInitialValues({
      'omnisns_instances_v1': brokenRaw,
    });
    final (_, fallbackInstances) = await store.loadState(catalog.services);
    expect(fallbackInstances.isNotEmpty, isTrue);
    final prefs = await SharedPreferences.getInstance();
    expect(prefs.getString('omnisns_instances_v1'), brokenRaw);
    expect(prefs.getString('omnisns_instances_v1_corrupt_backup'), brokenRaw);
  });

  testWidgets('MobileGestureOverlay handles tiny landscape/split-screen viewports without ArgumentError', (tester) async {
    for (final sz in const [Size(300, 40), Size(30, 300), Size(0, 0), Size(48, 56)]) {
      await tester.pumpWidget(
        MaterialApp(
          home: Center(
            child: SizedBox(
              width: sz.width,
              height: sz.height,
              child: MobileGestureOverlay(
                settings: const MobileGestureSettings(
                  enabled: true,
                  triggerSide: 'both',
                ),
                onAction: (_, _) {},
                onLiveScroll: (_, _) {},
                onHandleMoved: (_, _) {},
                onOpenSettings: () {},
              ),
            ),
          ),
        ),
      );
      expect(tester.takeException(), isNull);
    }
  });

  testWidgets('SettingsScreen persists gesture changes immediately via onGestureChanged', (tester) async {
    MobileGestureSettings? savedGesture;
    await tester.pumpWidget(
      MaterialApp(
        home: SettingsScreen(
          settings: const AppSettings(),
          onClearAllCookies: () async {},
          onGestureChanged: (g) => savedGesture = g,
        ),
      ),
    );
    await tester.tap(find.text('タッチジェスチャー設定'));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('gesture-enabled-switch')));
    await tester.pump();
    expect(savedGesture?.enabled, isFalse);
  });

  test('CRDT mergeFrom couples epoch with count so Android resets never resurrect remote counts', () {
    const today = '2026-04-08';
    const key = 'instagram:alice';

    // Desktop had today: 10, total: 20 at epoch 0, updatedAt 1000.
    // Android initiated reset (incrementing resetEpoch to 1) WITHOUT mutating Desktop's device entry.
    final androidLedger = FollowSyncLedger(
      accounts: {
        key: AccountFollowLedger(
          date: today,
          resetEpoch: 1,
          totalResetEpoch: 1,
          unfollowResetEpoch: 1,
          unfollowTotalResetEpoch: 1,
          devices: {
            'win-pc': DeviceFollowEntry(
              today: 10,
              total: 20,
              todayEpoch: 0,
              totalEpoch: 0,
              unfollowToday: 4,
              unfollowTotal: 9,
              unfollowTodayEpoch: 0,
              unfollowTotalEpoch: 0,
              updatedAt: 1000,
            ),
            'and-phone': DeviceFollowEntry(
              today: 0,
              total: 0,
              todayEpoch: 1,
              totalEpoch: 1,
              unfollowToday: 0,
              unfollowTotal: 0,
              unfollowTodayEpoch: 1,
              unfollowTotalEpoch: 1,
              updatedAt: 1005,
            ),
          },
        ),
      },
    );

    // Remote Gist still has pre-reset epoch 0 with Desktop's identical updatedAt 1000.
    final remoteGist = FollowSyncLedger(
      accounts: {
        key: AccountFollowLedger(
          date: today,
          resetEpoch: 0,
          totalResetEpoch: 0,
          unfollowResetEpoch: 0,
          unfollowTotalResetEpoch: 0,
          devices: {
            'win-pc': DeviceFollowEntry(
              today: 10,
              total: 20,
              todayEpoch: 0,
              totalEpoch: 0,
              unfollowToday: 4,
              unfollowTotal: 9,
              unfollowTodayEpoch: 0,
              unfollowTotalEpoch: 0,
              updatedAt: 1000,
            ),
          },
        ),
      },
    );

    androidLedger.mergeFrom(remoteGist, today);
    final acc = androidLedger.accounts[key]!;
    expect(acc.effectiveCounts(today), (0, 0));
    expect(acc.effectiveUnfollowCounts(today), (0, 0));
    final winDev = acc.devices['win-pc']!;
    expect(winDev.today, 0);
    expect(winDev.todayEpoch, 1);
    expect(winDev.total, 0);
    expect(winDev.totalEpoch, 1);
    expect(winDev.unfollowToday, 0);
    expect(winDev.unfollowTodayEpoch, 1);
    expect(winDev.unfollowTotal, 0);
    expect(winDev.unfollowTotalEpoch, 1);
  });

  test('DeviceFollowEntry.fromJson preserves signed negative PN-counter deltas across JSON roundtrip', () {
    const today = '2026-04-08';
    const key = 'instagram:alice';
    final ledger = FollowSyncLedger(
      accounts: {
        key: AccountFollowLedger(
          date: today,
          devices: {
            'win-pc': DeviceFollowEntry(
              today: 10,
              total: 10,
              unfollowToday: 5,
              unfollowTotal: 5,
              updatedAt: 100,
            ),
            'and-phone': DeviceFollowEntry(
              today: -3,
              total: -3,
              unfollowToday: -2,
              unfollowTotal: -2,
              updatedAt: 101,
            ),
          },
        ),
      },
    );

    final decoded = FollowSyncLedger.fromJson(
      jsonDecode(jsonEncode(ledger.toJson())) as Map<String, dynamic>,
    );
    final acc = decoded.accounts[key]!;
    expect(acc.devices['and-phone']!.today, -3);
    expect(acc.devices['and-phone']!.total, -3);
    expect(acc.devices['and-phone']!.unfollowToday, -2);
    expect(acc.devices['and-phone']!.unfollowTotal, -2);
    expect(acc.effectiveCounts(today), (7, 7));
    expect(acc.effectiveUnfollowCounts(today), (3, 3));
  });

  test('resolveCounterTargetInstance refuses conflicting cross-site handleHint over source handle', () {
    const threadsAlice = ServiceInstance(
      instanceId: 'threads-alice',
      serviceId: 'threads',
      name: 'Threads',
      category: 'social',
      url: 'https://www.threads.com/',
      colorHex: '#000000',
      badge: 'TH',
      notificationsEnabled: true,
      order: 0,
      detectedHandle: 'alice',
    );
    const igAlice = ServiceInstance(
      instanceId: 'ig-alice',
      serviceId: 'instagram',
      name: 'Instagram',
      category: 'social',
      url: 'https://www.instagram.com/',
      colorHex: '#E4405F',
      badge: 'IG',
      notificationsEnabled: true,
      order: 1,
      detectedHandle: 'alice',
    );
    const igCharlie = ServiceInstance(
      instanceId: 'ig-charlie',
      serviceId: 'instagram',
      name: 'Instagram',
      category: 'social',
      url: 'https://www.instagram.com/',
      colorHex: '#E4405F',
      badge: 'IG',
      notificationsEnabled: true,
      order: 2,
      detectedHandle: 'charlie',
    );

    // Explicit handleHint @charlie must NOT fall back to ig-alice even though source is @alice
    final blocked = resolveCounterTargetInstance(
      source: threadsAlice,
      instances: const [threadsAlice, igAlice],
      currentUrl: 'https://www.instagram.com/charlie/',
      explicitService: 'instagram',
      handleHint: 'charlie',
    );
    expect(blocked, isNull);

    // When matching ig-charlie exists, it resolves directly to ig-charlie
    final matched = resolveCounterTargetInstance(
      source: threadsAlice,
      instances: const [threadsAlice, igAlice, igCharlie],
      currentUrl: 'https://www.instagram.com/charlie/',
      explicitService: 'instagram',
      handleHint: 'charlie',
    );
    expect(matched?.instanceId, 'ig-charlie');
  });

  test('AppStore encrypts GitHub PAT via native Keystore channel and migrates legacy plaintext tokens', () async {
    const managerChannel = MethodChannel('com.pgdarksan.omnisns/webview_manager');
    final keystoreVault = <String, String>{};
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(managerChannel, (call) async {
      final args = call.arguments as Map? ?? const {};
      switch (call.method) {
        case 'secureSetSecret':
          final k = args['key'] as String? ?? '';
          final v = args['value'] as String? ?? '';
          if (v.isEmpty) {
            keystoreVault.remove(k);
          } else {
            keystoreVault[k] = v;
          }
          return true;
        case 'secureGetSecret':
          final k = args['key'] as String? ?? '';
          return keystoreVault[k];
        case 'secureDeleteSecret':
          final k = args['key'] as String? ?? '';
          keystoreVault.remove(k);
          return true;
        default:
          return null;
      }
    });
    addTearDown(() {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(managerChannel, null);
    });

    // Simulate legacy plaintext PAT in SharedPreferences
    SharedPreferences.setMockInitialValues({
      'omnisns_follow_sync_settings_v1': jsonEncode({
        'deviceId': 'and-test0001',
        'githubToken': 'ghp_legacyPlaintextToken123456',
        'gistId': 'abc123def456',
      }),
    });

    final store = AppStore();
    final (loadedSettings, loadedLedger) = await store.loadFollowSyncState();
    expect(loadedSettings.githubToken, 'ghp_legacyPlaintextToken123456');
    expect(keystoreVault['follow_sync_github_token_v1'], 'ghp_legacyPlaintextToken123456');

    // Legacy plaintext must have been scrubbed from SharedPreferences
    final prefs = await SharedPreferences.getInstance();
    final savedRaw = prefs.getString('omnisns_follow_sync_settings_v1') ?? '';
    expect(savedRaw.contains('ghp_legacyPlaintextToken123456'), isFalse);

    // Saving a new PAT stores it ONLY in Keystore, never in SharedPreferences JSON
    await store.saveFollowSyncState(
      loadedSettings.copyWith(githubToken: 'ghp_rotatedSecret999999'),
      loadedLedger,
    );
    expect(keystoreVault['follow_sync_github_token_v1'], 'ghp_rotatedSecret999999');
    final savedRaw2 = prefs.getString('omnisns_follow_sync_settings_v1') ?? '';
    expect(savedRaw2.contains('ghp_rotatedSecret999999'), isFalse);

    // Reloading retrieves the encrypted PAT transparently
    final (reloadedSettings, _) = await store.loadFollowSyncState();
    expect(reloadedSettings.githubToken, 'ghp_rotatedSecret999999');
  });

  testWidgets('ArchivedInstance roundtrips JSON and CatalogScreen displays saved logins tab for restore', (tester) async {
    const inst = ServiceInstance(
      instanceId: 'svc-instagram-sub01',
      serviceId: 'instagram',
      name: 'Instagram',
      accountLabel: 'サブ垢',
      profileName: 'omnisns_svc-instagram-sub01',
      category: 'major-sns',
      url: 'https://www.instagram.com/direct/inbox/',
      colorHex: '#E1306C',
      badge: 'IG',
      notificationsEnabled: true,
      order: 1,
      detectedHandle: 'sub_user',
    );
    const archived = ArchivedInstance(instance: inst, archivedAt: 1764000000);
    final roundtripped = ArchivedInstance.fromJson(archived.toJson(), 0);
    expect(roundtripped, isNotNull);
    expect(roundtripped!.instance.instanceId, 'svc-instagram-sub01');
    expect(roundtripped.instance.effectiveProfileName, 'omnisns_svc-instagram-sub01');
    expect(roundtripped.instance.detectedHandle, 'sub_user');
    expect(roundtripped.archivedAt, 1764000000);

    const svc = CatalogService(
      id: 'instagram',
      name: 'Instagram',
      aliases: ['ig'],
      category: 'major-sns',
      url: 'https://www.instagram.com/direct/inbox/',
      homeUrl: 'https://www.instagram.com/',
      colorHex: '#E1306C',
      badge: 'IG',
      description: 'Instagram DM',
    );

    NewInstanceRequest? result;
    await tester.pumpWidget(
      MaterialApp(
        home: Builder(
          builder: (ctx) => Scaffold(
            body: Center(
              child: ElevatedButton(
                onPressed: () async {
                  result = await Navigator.of(ctx).push<NewInstanceRequest>(
                    MaterialPageRoute(
                      builder: (_) => const CatalogScreen(
                        categories: [
                          CategoryMeta(
                            id: 'major-sns',
                            label: 'メジャーSNS',
                            description: '',
                          ),
                        ],
                        catalog: [svc],
                        existingInstances: [],
                        multiProfileSupported: true,
                        archivedInstances: [archived],
                        initialCategory: 'archived',
                      ),
                    ),
                  );
                },
                child: const Text('OPEN'),
              ),
            ),
          ),
        ),
      ),
    );

    await tester.tap(find.text('OPEN'));
    await tester.pumpAndSettle();

    expect(find.text('ログイン記憶 (1)'), findsOneWidget);
    expect(find.text('Instagram · サブ垢 (@sub_user)'), findsOneWidget);
    await tester.tap(find.text('呼び出す'));
    await tester.pumpAndSettle();

    expect(result, isNotNull);
    expect(result!.restoreArchivedInstanceId, 'svc-instagram-sub01');
  });

  testWidgets('CatalogScreen restore-or-add sheet allows deleting archived login via 削除 button', (tester) async {
    const archived = ArchivedInstance(
      archivedAt: 1700000000,
      instance: ServiceInstance(
        instanceId: 'svc-instagram-del01',
        serviceId: 'instagram',
        name: 'Instagram',
        accountLabel: '削除対象垢',
        detectedHandle: 'del_user',
        profileName: 'omnisns_svc-instagram-del01',
        category: 'major-sns',
        url: 'https://www.instagram.com/direct/inbox/',
        colorHex: '#E1306C',
        badge: 'IG',
        notificationsEnabled: true,
        order: 0,
      ),
    );
    const svc = CatalogService(
      id: 'instagram',
      name: 'Instagram',
      aliases: ['ig'],
      category: 'major-sns',
      url: 'https://www.instagram.com/direct/inbox/',
      homeUrl: 'https://www.instagram.com/',
      colorHex: '#E1306C',
      badge: 'IG',
      description: 'Instagram DM',
    );

    final purgedIds = <String>[];
    await tester.pumpWidget(
      MaterialApp(
        home: CatalogScreen(
          categories: const [
            CategoryMeta(
              id: 'major-sns',
              label: 'メジャーSNS',
              description: '',
            ),
          ],
          catalog: const [svc],
          existingInstances: const [],
          multiProfileSupported: true,
          archivedInstances: const [archived],
          onPurgeArchived: (id) async {
            purgedIds.add(id);
          },
        ),
      ),
    );
    await tester.pumpAndSettle();

    // Instagram カードの追加ボタンをタップしてログイン記憶呼び出しシートを開く
    await tester.tap(find.text('＋追加'));
    await tester.pumpAndSettle();

    expect(find.text('「Instagram」のログイン記憶があります'), findsOneWidget);
    expect(find.text('呼び出す'), findsOneWidget);
    final delBtn = find.byKey(const ValueKey('restore-sheet-delete-svc-instagram-del01'));
    expect(delBtn, findsOneWidget);
    expect(
      find.descendant(of: delBtn, matching: find.text('削除')),
      findsOneWidget,
    );

    await tester.tap(delBtn);
    await tester.pumpAndSettle();
    expect(find.text('ログイン記憶を完全削除'), findsOneWidget);

    await tester.tap(find.text('完全削除'));
    await tester.pumpAndSettle();

    expect(purgedIds, ['svc-instagram-del01']);
    expect(delBtn, findsNothing);
    expect(find.text('新規アカウントを作成'), findsOneWidget);
  });

  test('LocalJudge matches every shared Rust/Dart fixture case', () {
    final judge = LocalJudge.fromJson(
      File('assets/name_gender_dict.json').readAsStringSync(),
    );
    final cases = (jsonDecode(
      File('test/fixtures/local_judge_cases.json').readAsStringSync(),
    ) as List<dynamic>)
        .cast<Map<String, dynamic>>();
    expect(cases.length, greaterThanOrEqualTo(40));
    final failures = <String>[];
    for (final c in cases) {
      final category = c['category'] as String?;
      final u = c['u'] as String;
      final n = c['n'] as String;
      final bio = c['bio'] as String;
      final j = category == null
          ? judge.judgeFemale(u, n, bio)
          : judge.judgeCategory(category, u, n, bio);
      final got = switch (j.verdict) {
        LocalVerdict.match => 'match',
        LocalVerdict.noMatch => 'nomatch',
        LocalVerdict.unknown => 'unknown',
      };
      if (got != c['expect']) {
        failures.add(
          '${c['note']}: @$u / $n / $bio → $got (score ${j.score}) expected ${c['expect']}',
        );
      }
    }
    expect(failures, isEmpty, reason: failures.join('\n'));
  });

  test('LocalJudge romaji and width helpers handle common spellings', () {
    expect(romajiToKana('misaki'), 'みさき');
    expect(romajiToKana('shinnosuke'), 'しんのすけ');
    expect(romajiToKana('anna'), 'あんな');
    expect(romajiToKana('kenn'), 'けん');
    expect(romajiToKana('jumpei'), 'じゅんぺい');
    expect(romajiToKana('ohno'), 'おうの');
    expect(romajiToKana('matcha'), 'まっちゃ');
    expect(romajiToKana('lena'), 'れな');
    expect(romajiToKana('xyz'), isNull);
    expect(romajiToKana('girl'), isNull);
    expect(normalizeWidth('ＭＩＳＡＫＩ　ﾐｻｷ'), 'MISAKI ミサキ');
    expect(normalizeWidth('ｶﾞｷﾞﾊﾟ'), 'ガギパ');
  });

  test('JevService judges on the device: 女の子 with unknown handling and keyword categories', () async {
    expect(JevService.isFemalePresetCategory('女の子'), isTrue);
    expect(JevService.isFemalePresetCategory('カフェ・グルメ'), isFalse);

    final jev = JevService(inMemoryOnly: true, judgeLoader: _loadTestJudge);
    const girl = JevAccountCandidate(username: 'misaki_0312', displayName: 'みさき🎀');
    const boy = JevAccountCandidate(username: 'taku_ya', displayName: 'たくや');
    const unclear = JevAccountCandidate(username: 'user_8812');
    const cafe = JevAccountCandidate(
      username: 'cafe_tokyo',
      displayName: '東京カフェ',
      bio: '渋谷のコーヒー屋巡り',
    );

    var changed = await jev.updateSettings(enabled: true, category: '女の子');
    expect(changed, isTrue);
    expect(jev.isActive, isTrue);
    expect(jev.isFemaleMode, isTrue);
    var r = await jev.judgeAccounts([girl, boy, unclear]);
    expect(r, {'misaki_0312': true, 'taku_ya': false, 'user_8812': false});

    // 判定できないアカウントも表示する設定に切り替えると、再判定が必要になる
    changed = await jev.updateSettings(showUnknown: true);
    expect(changed, isTrue);
    expect(jev.jsConfigPayload()['showUnknown'], isTrue);
    r = await jev.judgeAccounts([girl, boy, unclear]);
    expect(r, {'misaki_0312': true, 'taku_ya': false, 'user_8812': true});

    // 同じ設定の再保存は再判定不要
    expect(await jev.updateSettings(showUnknown: true, enabled: true), isFalse);

    // 女の子以外の分類は分類名・関連語を含むかで判定（判定できない扱いはない）
    changed = await jev.updateSettings(category: 'カフェ・グルメ');
    expect(changed, isTrue);
    r = await jev.judgeAccounts([girl, cafe, unclear]);
    expect(r, {'misaki_0312': false, 'cafe_tokyo': true, 'user_8812': false});
  });

  test('ServiceInstance persists desktop uaMode and mobile gestures separate tabs from services', () {
    const inst = ServiceInstance(
      instanceId: 'svc-ig-1',
      serviceId: 'instagram',
      name: 'Instagram',
      category: 'major-sns',
      url: 'https://www.instagram.com/',
      colorHex: '#E1306C',
      badge: 'IG',
      notificationsEnabled: true,
      order: 0,
      uaMode: 'desktop',
    );
    final roundtripped = ServiceInstance.fromJson(inst.toJson(), 0);
    expect(roundtripped.isDesktopUa, isTrue);
    expect(buildUserAgentForMode('desktop'), contains('Windows NT'));
    expect(buildUserAgentForMode('mobile'), contains('Android'));

    final ids = kMobileGestureActions.map((a) => a.id).toSet();
    expect(ids.contains('previous-tab'), isTrue);
    expect(ids.contains('next-tab'), isTrue);
    expect(ids.contains('previous-service'), isTrue);
    expect(ids.contains('next-service'), isTrue);
  });

  test('Closing a subtab selects the right neighbor, or remaining tab when only 2 tabs exist', () {
    // 2タブ状態 [Main, t1] で t1 (idx=0) を閉じると残り（Main = null）へ移動
    expect(pickNextActiveSubTabAfterClose(const [], 0), isNull);

    // 3タブ状態 [Main, t1, t2] で t1 (idx=0) を閉じると右隣 t2 へ移動
    expect(pickNextActiveSubTabAfterClose(const ['t2'], 0), 't2');

    // 4タブ状態 [Main, t1, t2, t3] で t2 (idx=1) を閉じると右隣 t3 へ移動
    expect(pickNextActiveSubTabAfterClose(const ['t1', 't3'], 1), 't3');

    // 右端 t3 (idx=2) を閉じた場合は右隣がないため残りの末尾 t2 へ移動
    expect(pickNextActiveSubTabAfterClose(const ['t1', 't2'], 2), 't2');
  });

  test('Mobile GesturePath recognizes cardinal & diagonal straight strokes and rejects squiggly/zigzag strokes', () {
    // 水平・垂直の直線セグメントのみを頂点として出力（ブレを直線にスナップ）
    final straight = GesturePath(tremorPx: 10);
    straight.reset(const Offset(100, 100));
    straight.push(const Offset(140, 104));
    straight.push(const Offset(180, 97));
    expect(straight.shape, 'R');
    expect(straight.vertices, const [Offset(100, 100), Offset(180, 100)]);

    // 斜め4方向（SE / NW / NE / SW）を45°直線として認識
    final se = GesturePath(tremorPx: 10);
    se.reset(const Offset(100, 100));
    se.push(const Offset(140, 140));
    expect(se.invalidated, isFalse);
    expect(se.shape, 'SE');
    expect(se.vertices, const [Offset(100, 100), Offset(140, 140)]);
    expect(se.release(), 'SE');

    final nw = GesturePath(tremorPx: 10);
    nw.reset(const Offset(200, 200));
    nw.push(const Offset(150, 150));
    expect(nw.release(), 'NW');

    final ne = GesturePath(tremorPx: 10);
    ne.reset(const Offset(200, 200));
    ne.push(const Offset(250, 150));
    expect(ne.release(), 'NE');

    final sw = GesturePath(tremorPx: 10);
    sw.reset(const Offset(200, 200));
    sw.push(const Offset(150, 250));
    expect(sw.release(), 'SW');

    // 斜めストローク後に曲がる／ブレる動きは無効化
    final bentDiag = GesturePath(tremorPx: 10);
    bentDiag.reset(const Offset(100, 100));
    bentDiag.push(const Offset(140, 140));
    expect(bentDiag.shape, 'SE');
    bentDiag.push(const Offset(140, 220));
    expect(bentDiag.invalidated, isTrue);
    expect(bentDiag.release(), '');

    // ジグザグ・3方向目の曲がりは無効化
    final zigzag = GesturePath(tremorPx: 10);
    zigzag.reset(const Offset(100, 100));
    zigzag.push(const Offset(160, 100));
    zigzag.push(const Offset(160, 160));
    expect(zigzag.shape, 'RD');
    expect(
      zigzag.vertices,
      const [Offset(100, 100), Offset(160, 100), Offset(160, 160)],
    );
    zigzag.push(const Offset(220, 160));
    expect(zigzag.invalidated, isTrue);
    expect(zigzag.release(), '');

    // 連続スクロール時も純粋な垂直直線に固定
    final scroll = GesturePath(tremorPx: 10);
    scroll.reset(const Offset(100, 100));
    scroll.push(const Offset(100, 150));
    scroll.advanceLiveScroll(const Offset(135, 220));
    expect(scroll.vertices, const [Offset(100, 100), Offset(100, 220)]);
  });

  test('Time-window follow counter, catalog ordering, and archived account naming work cleanly', () {
    final t0 = DateTime(2026, 11, 26, 10, 0);
    final t2h = DateTime(2026, 11, 26, 12, 0);
    const base = ServiceInstance(
      instanceId: 'svc-ig-win',
      serviceId: 'instagram',
      name: 'Instagram',
      accountLabel: 'アカウント 3',
      detectedHandle: 'hanako',
      category: 'major-sns',
      url: 'https://www.instagram.com/',
      colorHex: '#E1306C',
      badge: 'IG',
      notificationsEnabled: true,
      order: 0,
    );

    // 10:00に2回、12:00に1回フォロー -> 1時間枠では1、3時間枠では3
    final step1 = base
        .withFollowWindowDelta(1, windowHours: 24, now: t0)
        .withFollowWindowDelta(1, windowHours: 24, now: t0);
    final step2 = step1.withFollowWindowDelta(1, windowHours: 24, now: t2h);
    expect(step2.effectiveFollowCountInWindow(1, t2h), 1);
    expect(step2.effectiveFollowCountInWindow(3, t2h), 3);
    final reset1h = step2.withFollowWindowReset(windowHours: 1, now: t2h);
    expect(reset1h.effectiveFollowCountInWindow(1, t2h), 0);
    expect(reset1h.effectiveFollowCountInWindow(3, t2h), 0);

    // 汎用ラベル「アカウント 3」より @handle を優先表示
    expect(formatArchivedAccountTitle(base), 'Instagram · @hanako');
    expect(
      formatArchivedAccountTitle(
        base.copyWith(accountLabel: '仕事用'),
      ),
      'Instagram · 仕事用 (@hanako)',
    );
    expect(accountDisplayLabel(base, 2, baseServiceName: 'Instagram'), '@hanako');

    // カタログ並び替え & AppSettings ラウンドトリップ
    const c1 = CatalogService(
      id: 'instagram',
      name: 'Instagram',
      aliases: [],
      category: 'major-sns',
      url: 'https://www.instagram.com/',
      homeUrl: 'https://www.instagram.com/',
      colorHex: '#E1306C',
      badge: 'IG',
      description: '',
    );
    const c2 = CatalogService(
      id: 'threads',
      name: 'Threads',
      aliases: [],
      category: 'major-sns',
      url: 'https://www.threads.com/',
      homeUrl: 'https://www.threads.com/',
      colorHex: '#18181B',
      badge: 'TH',
      description: '',
    );
    const c3 = CatalogService(
      id: 'bluesky',
      name: 'Bluesky',
      aliases: [],
      category: 'major-sns',
      url: 'https://bsky.app/',
      homeUrl: 'https://bsky.app/',
      colorHex: '#0085FF',
      badge: 'BS',
      description: '',
    );
    final sorted = sortCatalogServices([c1, c2, c3], const ['bluesky', 'instagram']);
    expect(sorted.map((s) => s.id).toList(), ['bluesky', 'instagram', 'threads']);

    final settings = const AppSettings(
      followWindowHours: 6,
      catalogOrder: ['bluesky', 'threads', 'bluesky'],
    );
    final rt = AppSettings.fromJson(settings.toJson());
    expect(rt.followWindowHours, 6);
    expect(rt.catalogOrder, ['bluesky', 'threads']);
  });

  test('AccountFilterSettings sanitizes bounds, formats summary, and roundtrips inside AppSettings', () {
    final emptyEnabled = const AccountFilterSettings(
      enabled: true,
      followingGreaterThanFollowers: true,
    ).sanitized();
    expect(emptyEnabled.hasAnyCondition, isFalse);
    expect(emptyEnabled.isActive, isFalse);
    expect(emptyEnabled.followingGreaterThanFollowers, isFalse);

    final swapped = const AccountFilterSettings(
      enabled: true,
      minFollowing: 500,
      maxFollowing: 100,
      minFollowers: 50,
      minOnewayHours: 72,
      maxOnewayHours: 24,
      followingGreaterThanFollowers: true,
    ).sanitized();
    expect(swapped.isActive, isTrue);
    expect(swapped.minFollowing, 100);
    expect(swapped.maxFollowing, 500);
    expect(swapped.minFollowers, 50);
    expect(swapped.minOnewayHours, 24);
    expect(swapped.maxOnewayHours, 72);
    expect(swapped.followingGreaterThanFollowers, isFalse);
    expect(swapped.summaryLabel, 'F 100〜500 · FW 50以上 · 片思い 24〜72時間');

    final onewayOnly = const AccountFilterSettings(
      enabled: true,
      minOnewayHours: 24,
    ).sanitized();
    expect(onewayOnly.isActive, isTrue);
    expect(onewayOnly.summaryLabel, '片思い 24時間以上');

    final jsCfg = swapped.toJsConfig();
    expect(jsCfg['enabled'], isTrue);
    expect(jsCfg['minFollowing'], 100);
    expect(jsCfg['maxFollowing'], 500);
    expect(jsCfg['minFollowers'], 50);
    expect(jsCfg['minOnewayHours'], 24);
    expect(jsCfg['maxOnewayHours'], 72);
    expect(jsCfg['followingGreaterThanFollowers'], isFalse);

    final appSettings = AppSettings(accountFilter: swapped);
    final restored = AppSettings.fromJson(appSettings.toJson());
    expect(restored.accountFilter.isActive, isTrue);
    expect(restored.accountFilter.minFollowing, 100);
    expect(restored.accountFilter.maxFollowing, 500);
    expect(restored.accountFilter.minFollowers, 50);
    expect(restored.accountFilter.minOnewayHours, 24);
    expect(restored.accountFilter.maxOnewayHours, 72);
    expect(restored.accountFilter.followingGreaterThanFollowers, isFalse);

    // 旧設定 JSON（followingGreaterThanFollowers: true のみ）は安全に無効化される
    final legacyGtOnly = AppSettings.fromJson(const {
      'isDarkMode': true,
      'accountFilter': {
        'enabled': true,
        'followingGreaterThanFollowers': true,
      },
    });
    expect(legacyGtOnly.accountFilter.isActive, isFalse);
    expect(legacyGtOnly.accountFilter.followingGreaterThanFollowers, isFalse);

    // 旧設定 JSON（accountFilter キー無し）からの後方互換読み込み
    final legacy = AppSettings.fromJson(const {'isDarkMode': true});
    expect(legacy.accountFilter.isActive, isFalse);
  });

  test('OmniWebViewController dispatches account filter get-config and state callbacks', () async {
    const channel = MethodChannel('com.pgdarksan.omnisns/webview_95');
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(channel, (call) async => null);
    addTearDown(() {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(channel, null);
    });

    var configRequested = 0;
    final states = <(bool, int, int, int, bool)>[];
    final ctrl = OmniWebViewController(
      initialUrl: 'https://bsky.app/',
      profileName: 'omnisns_bsky_af',
      userAgent: buildMobileUserAgent(),
      onAccountFilterGetConfig: () => configRequested++,
      onAccountFilterState: (active, matched, hidden, pending, autoFetching) {
        states.add((active, matched, hidden, pending, autoFetching));
      },
    );
    ctrl.attachPlatformView(95);

    const codec = StandardMethodCodec();
    Future<void> sendNative(String method, [Map<String, dynamic>? args]) async {
      final completer = Completer<void>();
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .handlePlatformMessage(
        channel.name,
        codec.encodeMethodCall(MethodCall(method, args)),
        (_) => completer.complete(),
      );
      await completer.future;
    }

    await sendNative('onAccountFilterGetConfig');
    await sendNative('onAccountFilterState', {
      'active': true,
      'matched': 4,
      'hidden': 9,
      'pending': 2,
      'autoFetching': false,
    });
    expect(configRequested, 1);
    expect(states, [(true, 4, 9, 2, false)]);
    ctrl.dispose();
  });

  testWidgets('HomeScreen account condition filter sheet saves conditions and displays live bar', (tester) async {
    SharedPreferences.setMockInitialValues({});
    const mgrChannel = MethodChannel('com.pgdarksan.omnisns/webview_manager');
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(mgrChannel, (call) async {
      if (call.method == 'isMultiProfileSupported') return true;
      return true;
    });
    addTearDown(() {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(mgrChannel, null);
    });

    await tester.pumpWidget(
      MaterialApp(
        home: HomeScreen(
          store: AppStore(),
          onThemeChanged: (_) {},
        ),
      ),
    );
    await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 100)));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    final chip = find.byKey(const ValueKey('account-filter-chip'));
    expect(chip, findsOneWidget);
    expect(find.byKey(const ValueKey('account-filter-status-bar')), findsNothing);

    // 条件未設定状態でタップすると条件設定シートが開く
    await tester.tap(chip);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 250));

    expect(find.byKey(const ValueKey('af-sheet-min-following')), findsOneWidget);
    expect(find.byKey(const ValueKey('af-sheet-min-oneway-hours')), findsOneWidget);
    expect(find.byKey(const ValueKey('af-sheet-max-oneway-hours')), findsOneWidget);
    expect(find.byKey(const ValueKey('af-sheet-oneway-quick-24')), findsOneWidget);
    // 削除済みのクイックプリセット・フォロー多めチェックボックスが表示されないこと
    expect(find.text('フォロー多め (F>FW)'), findsNothing);
    expect(find.text('F 100以上'), findsNothing);
    expect(find.text('FW 100以上'), findsNothing);
    expect(find.text('F 100以上 & F>FW'), findsNothing);
    expect(find.byKey(const ValueKey('af-sheet-following-gt')), findsNothing);

    await tester.enterText(
      find.byKey(const ValueKey('af-sheet-min-following')),
      '100',
    );
    await tester.enterText(
      find.byKey(const ValueKey('af-sheet-min-followers')),
      '50',
    );
    await tester.tap(find.byKey(const ValueKey('af-sheet-oneway-quick-24')));
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('af-sheet-save')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 250));

    expect(find.byKey(const ValueKey('account-filter-status-bar')), findsOneWidget);
    expect(
      find.descendant(
        of: find.byKey(const ValueKey('account-filter-status-bar')),
        matching: find.textContaining('F 100以上 · FW 50以上 · 片思い 24時間以上'),
      ),
      findsOneWidget,
    );

    // 再度チップをタップするとクイック OFF できる
    await tester.tap(chip);
    await tester.pump();
    expect(find.byKey(const ValueKey('account-filter-status-bar')), findsNothing);
  });

  test('crossServiceAccountDisplayLabel, headerAccountScope, and dockedInHeader roundtrip cleanly', () {
    const igMain = ServiceInstance(
      instanceId: 'ig-1',
      serviceId: 'instagram',
      name: 'Instagram',
      accountLabel: 'メイン',
      category: 'major-sns',
      url: 'https://www.instagram.com/direct/inbox/',
      colorHex: '#E1306C',
      badge: 'IG',
      notificationsEnabled: true,
      order: 0,
    );
    const igLoggedIn = ServiceInstance(
      instanceId: 'ig-2',
      serviceId: 'instagram',
      name: 'Instagram',
      accountLabel: 'メイン',
      detectedHandle: 'alice_ig',
      category: 'major-sns',
      url: 'https://www.instagram.com/direct/inbox/',
      colorHex: '#E1306C',
      badge: 'IG',
      notificationsEnabled: true,
      order: 1,
    );
    const bskyCustom = ServiceInstance(
      instanceId: 'bsky-1',
      serviceId: 'bluesky',
      name: 'Bluesky',
      accountLabel: 'ブルスカ本垢',
      detectedHandle: 'alice.bsky.social',
      category: 'major-sns',
      url: 'https://bsky.app/messages',
      colorHex: '#0085FF',
      badge: 'BS',
      notificationsEnabled: true,
      order: 2,
    );

    // 1垢のみ・未検出・汎用ラベルはSNS名を表示
    expect(
      crossServiceAccountDisplayLabel(igMain, 0, 1, baseServiceName: 'Instagram'),
      'Instagram',
    );
    // 複数垢で未検出・汎用ラベルは従来通り メイン / アカウント 2
    expect(
      crossServiceAccountDisplayLabel(igMain, 0, 2, baseServiceName: 'Instagram'),
      'メイン',
    );
    // ログイン検出済み @handle があれば優先表示
    expect(
      crossServiceAccountDisplayLabel(igLoggedIn, 0, 1, baseServiceName: 'Instagram'),
      '@alice_ig',
    );
    // ユーザー命名のカスタムラベルは最優先
    expect(
      crossServiceAccountDisplayLabel(bskyCustom, 0, 1, baseServiceName: 'Bluesky'),
      'ブルスカ本垢',
    );

    const settings = AppSettings(
      headerAccountScope: 'service',
      gesture: MobileGestureSettings(
        dockedInHeader: true,
        handleXFraction: 0.25,
        handleYFraction: 0.70,
      ),
    );
    final restored = AppSettings.fromJson(settings.toJson());
    expect(restored.headerAccountScope, 'service');
    expect(restored.isHeaderAllAccounts, isFalse);
    expect(restored.gesture.dockedInHeader, isTrue);
    expect(restored.gesture.handleXFraction, closeTo(0.25, 0.001));
    expect(restored.gesture.handleYFraction, closeTo(0.70, 0.001));

    // 旧JSON（キー無し）は全SNS表示 & フロート状態へフォールバック
    final legacy = AppSettings.fromJson(const {});
    expect(legacy.headerAccountScope, 'all');
    expect(legacy.isHeaderAllAccounts, isTrue);
    expect(legacy.gesture.dockedInHeader, isFalse);
  });

  testWidgets('HomeScreen displays Instagram and Bluesky accounts together in header, switches across SNS, and handles collapsed narrow layout', (tester) async {
    SharedPreferences.setMockInitialValues({
      'omnisns_instances_v1': jsonEncode([
        {
          'instanceId': 'ig-main',
          'serviceId': 'instagram',
          'name': 'Instagram',
          'accountLabel': 'メイン',
          'detectedHandle': 'insta_main',
          'profileName': 'omnisns_ig-main',
          'category': 'major-sns',
          'url': 'https://www.instagram.com/direct/inbox/',
          'colorHex': '#E1306C',
          'badge': 'IG',
          'notificationsEnabled': true,
          'order': 0,
        },
        {
          'instanceId': 'ig-sub',
          'serviceId': 'instagram',
          'name': 'Instagram',
          'accountLabel': 'サブ垢',
          'profileName': 'omnisns_ig-sub',
          'category': 'major-sns',
          'url': 'https://www.instagram.com/direct/inbox/',
          'colorHex': '#E1306C',
          'badge': 'IG',
          'notificationsEnabled': true,
          'order': 1,
        },
        {
          'instanceId': 'bsky-main',
          'serviceId': 'bluesky',
          'name': 'Bluesky',
          'accountLabel': 'メイン',
          'detectedHandle': 'bsky_user',
          'profileName': 'omnisns_bsky-main',
          'category': 'major-sns',
          'url': 'https://bsky.app/messages',
          'colorHex': '#0085FF',
          'badge': 'BS',
          'notificationsEnabled': true,
          'order': 2,
        },
      ]),
      'omnisns_settings_v1': jsonEncode({
        'isDarkMode': true,
        'activeInstanceId': 'ig-main',
        'headerAccountScope': 'all',
        'isBottomTabsCollapsed': true,
        'gesture': {
          'enabled': true,
          'dockedInHeader': true,
        },
      }),
    });
    const mgrChannel = MethodChannel('com.pgdarksan.omnisns/webview_manager');
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(mgrChannel, (call) async {
      if (call.method == 'isMultiProfileSupported') return true;
      return true;
    });
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(SystemChannels.platform_views, (call) async => null);
    addTearDown(() {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(mgrChannel, null);
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(SystemChannels.platform_views, null);
    });

    tester.view.physicalSize = const Size(520, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    final store = AppStore();
    await tester.pumpWidget(
      MaterialApp(
        home: HomeScreen(store: store, onThemeChanged: (_) {}),
      ),
    );
    await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 100)));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    // デフォルト（全SNSモード）で Instagram 2垢 + Bluesky 1垢 が同じヘッダーに並ぶ
    expect(find.byKey(const ValueKey('header-account-pill-ig-main')), findsOneWidget);
    expect(find.byKey(const ValueKey('header-account-pill-ig-sub')), findsOneWidget);
    expect(find.byKey(const ValueKey('header-account-pill-bsky-main')), findsOneWidget);
    expect(find.text('@insta_main'), findsOneWidget);
    expect(find.text('サブ垢'), findsOneWidget);
    expect(find.text('@bsky_user'), findsOneWidget);

    // ヘッダーの Bluesky ピルをタップして Instagram -> Bluesky へ瞬時切替
    await tester.tap(find.byKey(const ValueKey('header-account-pill-bsky-main')));
    await tester.pump();
    final savedAfterTap = await tester.runAsync(() async {
      await Future<void>.delayed(const Duration(milliseconds: 60));
      final catalog = await store.loadCatalog();
      final (s, _) = await store.loadState(catalog.services);
      return s;
    });
    expect(savedAfterTap?.activeInstanceId, 'bsky-main');

    // スコープ切替チップをタップすると現在SNS（Bluesky）のみ表示に切り替わる
    await tester.tap(find.byKey(const ValueKey('header-account-scope-toggle')));
    await tester.pump();
    expect(find.byKey(const ValueKey('header-account-pill-bsky-main')), findsOneWidget);
    expect(find.byKey(const ValueKey('header-account-pill-ig-main')), findsNothing);

    // もう1回タップすると全SNS表示に戻る
    await tester.tap(find.byKey(const ValueKey('header-account-scope-toggle')));
    await tester.pump();
    expect(find.byKey(const ValueKey('header-account-pill-ig-main')), findsOneWidget);
    expect(find.byKey(const ValueKey('header-account-pill-bsky-main')), findsOneWidget);

    // 狭い 360dp スマホ幅 + 下部タブ折り畳み + ジェスチャー収納済み + ヘッダー折り畳みでも
    // オーバーフローせず、折り畳みヘッダーバーから Instagram へ切替可能
    tester.view.physicalSize = const Size(360, 800);
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('header-collapse-button')));
    await tester.pump();
    expect(tester.takeException(), isNull);
    expect(find.byKey(const ValueKey('header-gesture-dock-button')), findsOneWidget);
    expect(find.byKey(const ValueKey('collapsed-account-pill-ig-main')), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('collapsed-account-pill-ig-main')));
    await tester.pump();
    final savedAfterCollapsedTap = await tester.runAsync(() async {
      await Future<void>.delayed(const Duration(milliseconds: 60));
      final catalog = await store.loadCatalog();
      final (s, _) = await store.loadState(catalog.services);
      return s;
    });
    expect(savedAfterCollapsedTap?.activeInstanceId, 'ig-main');

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets('Gesture orb drags into header to dock and returns on tap or downward drag', (tester) async {
    SharedPreferences.setMockInitialValues({
      'omnisns_settings_v1': jsonEncode({
        'isDarkMode': true,
        'gesture': {
          'enabled': true,
          'triggerSide': 'right',
          'handleXFraction': 0.85,
          'handleYFraction': 0.60,
          'dockedInHeader': false,
        },
      }),
    });
    const mgrChannel = MethodChannel('com.pgdarksan.omnisns/webview_manager');
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(mgrChannel, (call) async => true);
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(SystemChannels.platform_views, (call) async => null);
    addTearDown(() {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(mgrChannel, null);
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(SystemChannels.platform_views, null);
    });

    tester.view.physicalSize = const Size(400, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    final store = AppStore();
    await tester.pumpWidget(
      MaterialApp(
        home: HomeScreen(store: store, onThemeChanged: (_) {}),
      ),
    );
    await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 100)));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    final orbFinder = find.byKey(const ValueKey('mobile-gesture-orb-0'));
    expect(orbFinder, findsOneWidget);
    expect(find.byKey(const ValueKey('header-gesture-dock-button')), findsNothing);

    // 1. オーブを長押しして移動モードに入り、上のヘッダー領域へドラッグして離すとヘッダーに収納される
    final orbCenter = tester.getCenter(orbFinder);
    final gesture = await tester.startGesture(orbCenter);
    await tester.pump(const Duration(milliseconds: 420));
    expect(find.byKey(const ValueKey('header-gesture-dock-target')), findsOneWidget);
    expect(find.byKey(const ValueKey('floating-orb-drag-ghost')), findsOneWidget);

    await gesture.moveTo(const Offset(240, 22));
    await tester.pump(const Duration(milliseconds: 50));
    expect(find.text('離すとヘッダーに収納します'), findsOneWidget);

    await gesture.up();
    await tester.pump();
    final dockedSettings = await tester.runAsync(() async {
      await Future<void>.delayed(const Duration(milliseconds: 60));
      final catalog = await store.loadCatalog();
      final (s, _) = await store.loadState(catalog.services);
      return s;
    });

    expect(find.byKey(const ValueKey('mobile-gesture-orb-0')), findsNothing);
    expect(find.byKey(const ValueKey('header-gesture-dock-button')), findsOneWidget);
    expect(dockedSettings?.gesture.dockedInHeader, isTrue);
    // 収納しても元の配置座標は壊さず保持される
    expect(dockedSettings?.gesture.handleXFraction, closeTo(0.85, 0.01));
    expect(dockedSettings?.gesture.handleYFraction, closeTo(0.60, 0.01));

    // 2. ヘッダーの収納アイコンをタップすると元の位置へ復帰する
    await tester.tap(find.byKey(const ValueKey('header-gesture-dock-button')));
    await tester.pump();
    await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 60)));

    expect(find.byKey(const ValueKey('mobile-gesture-orb-0')), findsOneWidget);
    expect(find.byKey(const ValueKey('header-gesture-dock-button')), findsNothing);

    // 3. もう一度ヘッダーに収納し、今度はヘッダーから下へドラッグして好きな位置へ配置する
    final orbCenter2 = tester.getCenter(find.byKey(const ValueKey('mobile-gesture-orb-0')));
    final gDock = await tester.startGesture(orbCenter2);
    await tester.pump(const Duration(milliseconds: 420));
    await gDock.moveTo(const Offset(220, 20));
    await tester.pump(const Duration(milliseconds: 40));
    await gDock.up();
    await tester.pump();
    expect(find.byKey(const ValueKey('header-gesture-dock-button')), findsOneWidget);

    final dockCenter = tester.getCenter(find.byKey(const ValueKey('header-gesture-dock-button')));
    final gPull = await tester.startGesture(dockCenter);
    await tester.pump(const Duration(milliseconds: 40));
    await gPull.moveTo(const Offset(120, 420));
    await tester.pump(const Duration(milliseconds: 40));
    expect(find.byKey(const ValueKey('floating-orb-drag-ghost')), findsOneWidget);
    await gPull.up();
    await tester.pump();
    final pulledSettings = await tester.runAsync(() async {
      await Future<void>.delayed(const Duration(milliseconds: 60));
      final catalog = await store.loadCatalog();
      final (s, _) = await store.loadState(catalog.services);
      return s;
    });

    expect(find.byKey(const ValueKey('mobile-gesture-orb-0')), findsOneWidget);
    expect(find.byKey(const ValueKey('header-gesture-dock-button')), findsNothing);
    expect(pulledSettings?.gesture.dockedInHeader, isFalse);
    expect(pulledSettings?.gesture.handleXFraction, lessThan(0.5));

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets('GestureSettingsScreen toggles header dock state immediately', (tester) async {
    MobileGestureSettings? updated;
    await tester.pumpWidget(
      MaterialApp(
        home: GestureSettingsScreen(
          initialSettings: const MobileGestureSettings(enabled: true, dockedInHeader: false),
          onChanged: (next) => updated = next,
        ),
      ),
    );
    await tester.tap(find.byKey(const ValueKey('gesture-docked-switch')));
    await tester.pump();
    expect(updated?.dockedInHeader, isTrue);
  });

  test('Reset countdown formatters, window reset bounds, unread title parser, and sticky unread guard work cleanly', () {
    // 1. リセット残り時間フォーマッター
    expect(formatResetRemaining(0), 'まもなく');
    expect(formatResetRemaining(-5), 'まもなく');
    expect(formatResetRemaining(42), '42秒');
    expect(formatResetRemaining(15 * 60 + 8), '15分08秒');
    expect(formatResetRemaining(23 * 3600 + 5 * 60), '23時間05分');
    expect(formatResetRemaining(2 * 86400 + 3 * 3600 + 15 * 60), '2日3時間15分');

    final baseDt = DateTime(2026, 11, 28, 9, 30);
    expect(
      formatResetClock(
        DateTime(2026, 11, 28, 14, 5).millisecondsSinceEpoch ~/ 1000,
        baseDt,
      ),
      '14:05',
    );
    expect(
      formatResetClock(
        DateTime(2026, 11, 29, 8, 15).millisecondsSinceEpoch ~/ 1000,
        baseDt,
      ),
      '明日 08:15',
    );

    // 2. 複数端末イベント＆減算込みのリセット予定時刻算出
    const now = 1795400000;
    final acc = AccountFollowLedger(
      date: '2026-11-28',
      devices: {
        'win-1': DeviceFollowEntry(
          followEvents: [now - 100000, now - 7200, now - 600],
          unfollowEvents: [now - 3600],
          updatedAt: now - 600,
        ),
        'and-1': DeviceFollowEntry(
          followEvents: [now - 3600, now - 120],
          followDeductions: [now - 60],
          updatedAt: now - 60,
        ),
      },
    );
    expect(acc.effectiveWindowFollowCount(now, 24), 3);
    expect(
      acc.effectiveWindowFollowResetTimes(now, 24),
      ((now - 7200) + 24 * 3600, (now - 600) + 24 * 3600),
    );
    expect(
      acc.effectiveWindowUnfollowResetTimes(now, 24),
      ((now - 3600) + 24 * 3600, (now - 3600) + 24 * 3600),
    );

    // 3. タイトル未読パーサー（プロフィール年齢誤検知防止）
    expect(parseUnreadCountFromTitle('• (4) Slack'), 4);
    expect(parseUnreadCountFromTitle('(0) Instagram'), 0);
    expect(parseUnreadCountFromTitle('受信トレイ (5) - user@gmail.com'), 5);
    expect(parseUnreadCountFromTitle('さくら (22) (@sakura) • Instagram写真と動画'), 0);
    expect(parseUnreadCountFromTitle('Alice [21] / X'), 0);

    // 4. 既読後の残留タイトルバッジ抑制 & 新規通知再表示
    final (eff1, ack1, set1, _) = resolveTabUnreadUpdate(
      rawUnread: 1,
      unreadOverride: 0,
      cleared: true,
    );
    expect(eff1, 0);
    expect(ack1, 1);
    expect(set1, isTrue);

    // 残留 "(1)" が再発火しても抑制される
    final (eff2, ack2, _, _) = resolveTabUnreadUpdate(
      rawUnread: 1,
      prevAcknowledged: ack1,
      prevAckElapsedMs: 1200,
    );
    expect(eff2, 0);
    expect(ack2, 1);

    // 5秒以上クリーン状態が続くと抑制が解除され、次の "(1)" 通知は再表示される
    final (eff3, ack3, _, clear3) = resolveTabUnreadUpdate(
      rawUnread: 0,
      prevAcknowledged: ack2,
      prevAckElapsedMs: 6000,
    );
    expect(eff3, 0);
    expect(ack3, 0);
    expect(clear3, isTrue);

    final (eff4, _, _, _) = resolveTabUnreadUpdate(
      rawUnread: 1,
      prevAcknowledged: ack3,
    );
    expect(eff4, 1);
  });

  testWidgets('Follow counter sheet displays reset remaining time for follow and unfollow counters', (tester) async {
    final nowSecs = DateTime.now().millisecondsSinceEpoch ~/ 1000;
    SharedPreferences.setMockInitialValues({
      'omnisns_instances_v1': jsonEncode([
        {
          'instanceId': 'ig-main',
          'serviceId': 'instagram',
          'name': 'Instagram',
          'accountLabel': 'メイン',
          'profileName': 'omnisns_ig-main',
          'category': 'major-sns',
          'url': 'https://www.instagram.com/direct/inbox/',
          'colorHex': '#E1306C',
          'badge': 'IG',
          'notificationsEnabled': true,
          'order': 0,
          'followCountToday': 2,
          'followCountTotal': 2,
          'unfollowCountToday': 1,
          'unfollowCountTotal': 1,
          'followEvents': [nowSecs - 7200, nowSecs - 600],
          'unfollowEvents': [nowSecs - 1800],
        },
      ]),
      'omnisns_settings_v1': jsonEncode({
        'isDarkMode': true,
        'activeInstanceId': 'ig-main',
        'followWindowHours': 24,
      }),
    });
    const mgrChannel = MethodChannel('com.pgdarksan.omnisns/webview_manager');
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(mgrChannel, (call) async => true);
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(SystemChannels.platform_views, (call) async => null);
    addTearDown(() {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(mgrChannel, null);
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(SystemChannels.platform_views, null);
    });

    tester.view.physicalSize = const Size(400, 820);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    final store = AppStore();
    await tester.pumpWidget(
      MaterialApp(
        home: HomeScreen(store: store, onThemeChanged: (_) {}),
      ),
    );
    await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 100)));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    await tester.tap(find.byKey(const ValueKey('follow-counter-chip')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 350));

    final followCountdown = find.byKey(const ValueKey('follow-sheet-reset-countdown'));
    final unfollowCountdown = find.byKey(const ValueKey('unfollow-sheet-reset-countdown'));
    expect(followCountdown, findsOneWidget);
    expect(unfollowCountdown, findsOneWidget);

    // 複数フォロー（2時間前・10分前）は次回1件減少と全リセットの残り時間を両方表示
    expect(
      find.descendant(of: followCountdown, matching: find.textContaining('1件減少まで')),
      findsOneWidget,
    );
    expect(
      find.descendant(of: followCountdown, matching: find.textContaining('全リセット')),
      findsOneWidget,
    );
    // 単一アンフォロー（30分前）はリセットまで残り時間を表示
    expect(
      find.descendant(of: unfollowCountdown, matching: find.textContaining('リセットまで')),
      findsOneWidget,
    );

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets('Gesture orb stows to header by direct drag alone without long press while normal up gesture still works', (tester) async {
    SharedPreferences.setMockInitialValues({
      'omnisns_settings_v1': jsonEncode({
        'isDarkMode': true,
        'gesture': {
          'enabled': true,
          'triggerSide': 'right',
          'handleXFraction': 0.85,
          'handleYFraction': 0.60,
          'dockedInHeader': false,
        },
      }),
    });
    const mgrChannel = MethodChannel('com.pgdarksan.omnisns/webview_manager');
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(mgrChannel, (call) async => true);
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(SystemChannels.platform_views, (call) async => null);
    addTearDown(() {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(mgrChannel, null);
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(SystemChannels.platform_views, null);
    });

    tester.view.physicalSize = const Size(400, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    final store = AppStore();
    await tester.pumpWidget(
      MaterialApp(
        home: HomeScreen(store: store, onThemeChanged: (_) {}),
      ),
    );
    await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 100)));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    final orbFinder = find.byKey(const ValueKey('mobile-gesture-orb-0'));
    expect(orbFinder, findsOneWidget);

    // 1. 中央付近までの通常の上フリックは収納せずジェスチャーのまま
    final orbCenter1 = tester.getCenter(orbFinder);
    final normalUp = await tester.startGesture(orbCenter1);
    await tester.pump(const Duration(milliseconds: 20));
    await normalUp.moveTo(Offset(orbCenter1.dx, orbCenter1.dy - 120));
    await tester.pump(const Duration(milliseconds: 20));
    await normalUp.up();
    await tester.pump();
    expect(find.byKey(const ValueKey('mobile-gesture-orb-0')), findsOneWidget);
    expect(find.byKey(const ValueKey('header-gesture-dock-button')), findsNothing);

    // 2. 上端ヘッダーまで直接ドラッグして引き戻すと収納をキャンセルできる
    final orbCenter2 = tester.getCenter(orbFinder);
    final abortDrag = await tester.startGesture(orbCenter2);
    await tester.pump(const Duration(milliseconds: 20));
    await abortDrag.moveTo(const Offset(240, 24));
    await tester.pump(const Duration(milliseconds: 30));
    expect(find.text('離すとヘッダーに収納します'), findsOneWidget);
    await abortDrag.moveTo(Offset(240, orbCenter2.dy));
    await tester.pump(const Duration(milliseconds: 30));
    await abortDrag.up();
    await tester.pump();
    expect(find.byKey(const ValueKey('mobile-gesture-orb-0')), findsOneWidget);
    expect(find.byKey(const ValueKey('header-gesture-dock-button')), findsNothing);

    // 3. 長押しなし（即座にドラッグ開始）でそのままヘッダーへ持っていって離すと収納される
    final orbCenter3 = tester.getCenter(orbFinder);
    final directDock = await tester.startGesture(orbCenter3);
    await tester.pump(const Duration(milliseconds: 20));
    await directDock.moveTo(Offset(orbCenter3.dx, orbCenter3.dy - 80));
    await tester.pump(const Duration(milliseconds: 220)); // live scroll arm 後でも収納へ切替可能
    await directDock.moveTo(const Offset(240, 22));
    await tester.pump(const Duration(milliseconds: 40));
    expect(find.byKey(const ValueKey('header-gesture-dock-target')), findsOneWidget);
    expect(find.text('離すとヘッダーに収納します'), findsOneWidget);
    await directDock.up();
    await tester.pump();

    final saved = await tester.runAsync(() async {
      await Future<void>.delayed(const Duration(milliseconds: 60));
      final catalog = await store.loadCatalog();
      final (s, _) = await store.loadState(catalog.services);
      return s;
    });
    expect(find.byKey(const ValueKey('mobile-gesture-orb-0')), findsNothing);
    expect(find.byKey(const ValueKey('header-gesture-dock-button')), findsOneWidget);
    expect(saved?.gesture.dockedInHeader, isTrue);
    expect(saved?.gesture.handleXFraction, closeTo(0.85, 0.01));
    expect(saved?.gesture.handleYFraction, closeTo(0.60, 0.01));

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets('Close-all-except-main-tab button and gesture close only current account subtabs and return to main tab', (tester) async {
    SharedPreferences.setMockInitialValues({
      'omnisns_instances_v1': jsonEncode([
        {
          'instanceId': 'ig-main',
          'serviceId': 'instagram',
          'name': 'Instagram',
          'accountLabel': 'メイン',
          'profileName': 'omnisns_ig-main',
          'category': 'major-sns',
          'url': 'https://www.instagram.com/direct/inbox/',
          'colorHex': '#E1306C',
          'badge': 'IG',
          'notificationsEnabled': true,
          'order': 0,
        },
        {
          'instanceId': 'bsky-main',
          'serviceId': 'bluesky',
          'name': 'Bluesky',
          'accountLabel': 'メイン',
          'profileName': 'omnisns_bsky-main',
          'category': 'major-sns',
          'url': 'https://bsky.app/',
          'colorHex': '#0085FF',
          'badge': 'BS',
          'notificationsEnabled': true,
          'order': 1,
        },
      ]),
      'omnisns_settings_v1': jsonEncode({
        'isDarkMode': true,
        'activeInstanceId': 'ig-main',
        'headerAccountScope': 'all',
        'gesture': {
          'enabled': true,
          'triggerSide': 'right',
          'handleXFraction': 0.90,
          'handleYFraction': 0.62,
          'dockedInHeader': false,
          'gestures': {
            'L': 'close-other-tabs',
          },
        },
      }),
    });
    const mgrChannel = MethodChannel('com.pgdarksan.omnisns/webview_manager');
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(mgrChannel, (call) async => true);
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(SystemChannels.platform_views, (call) async => null);
    addTearDown(() {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(mgrChannel, null);
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(SystemChannels.platform_views, null);
    });

    tester.view.physicalSize = const Size(480, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    expect(
      kMobileGestureActions.any((a) => a.id == 'close-other-tabs'),
      isTrue,
    );

    final store = AppStore();
    await tester.pumpWidget(
      MaterialApp(
        home: HomeScreen(store: store, onThemeChanged: (_) {}),
      ),
    );
    await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 100)));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    // 初期状態ではサブタブバー非表示
    expect(find.byKey(const ValueKey('subtab-strip')), findsNothing);

    // Instagram メインコントローラからサブタブを2枚開く（2枚目をアクティブに）
    final igMainCtrl = tester
        .widget<OmniWebViewWidget>(find.byKey(const ValueKey('wv-ig-main')))
        .controller;
    igMainCtrl.onOpenNewTab?.call('https://www.instagram.com/alice/', false);
    await tester.pump();
    igMainCtrl.onOpenNewTab?.call('https://www.instagram.com/bob/', true);
    await tester.pump();

    // 狭い 360dp 幅でもサブタブバー＋「メイン以外」ボタンがオーバーフローしないことを検証
    tester.view.physicalSize = const Size(360, 800);
    await tester.pump();
    expect(tester.takeException(), isNull);
    expect(find.byKey(const ValueKey('subtab-strip')), findsOneWidget);
    expect(find.byKey(const ValueKey('subtab-pill-main')), findsOneWidget);
    expect(find.byKey(const ValueKey('subtab-pill-sub-1')), findsOneWidget);
    expect(
      find.byKey(const ValueKey('subtab-pill-sub-2'), skipOffstage: false),
      findsOneWidget,
    );
    expect(find.byKey(const ValueKey('subtab-close-others-button')), findsOneWidget);

    tester.view.physicalSize = const Size(480, 800);
    await tester.pump();

    final sub1Ctrl = tester
        .widget<OmniWebViewWidget>(
          find.byKey(const ValueKey('wv-sub-sub-1'), skipOffstage: false),
        )
        .controller;
    final sub2Ctrl = tester
        .widget<OmniWebViewWidget>(
          find.byKey(const ValueKey('wv-sub-sub-2'), skipOffstage: false),
        )
        .controller;
    expect(igMainCtrl.isActive, isFalse);
    expect(sub2Ctrl.isActive, isTrue);

    // 別アカウント（Bluesky）にもサブタブを1枚開いておく
    final bskyPill = find.byKey(const ValueKey('header-account-pill-bsky-main'));
    await tester.tap(bskyPill);
    await tester.pump();
    final bskyMainCtrl = tester
        .widget<OmniWebViewWidget>(
          find.byKey(const ValueKey('wv-bsky-main'), skipOffstage: false),
        )
        .controller;
    bskyMainCtrl.onOpenNewTab?.call('https://bsky.app/profile/alice', true);
    await tester.pump();
    expect(
      find.byKey(const ValueKey('subtab-pill-sub-3'), skipOffstage: false),
      findsOneWidget,
    );
    final bskySubCtrl = tester
        .widget<OmniWebViewWidget>(
          find.byKey(const ValueKey('wv-sub-sub-3'), skipOffstage: false),
        )
        .controller;

    // Instagram に戻り、「メイン以外」ボタンをタップ
    final igPill = find.byKey(const ValueKey('header-account-pill-ig-main'));
    await tester.tap(igPill);
    await tester.pump();
    expect(find.byKey(const ValueKey('subtab-close-others-button')), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('subtab-close-others-button')));
    await tester.pump();

    // Instagram の追加タブ2枚のみ閉じられ、メインタブが再アクティブ化する
    expect(sub1Ctrl.isDisposed, isTrue);
    expect(sub2Ctrl.isDisposed, isTrue);
    expect(igMainCtrl.isDisposed, isFalse);
    expect(igMainCtrl.isActive, isTrue);
    expect(find.byKey(const ValueKey('subtab-strip')), findsNothing);
    expect(find.text('メインタブ以外のタブ 2 件を閉じました'), findsOneWidget);

    // Bluesky に切り替えると Bluesky のサブタブは残っている
    await tester.tap(bskyPill);
    await tester.pump();
    expect(bskySubCtrl.isDisposed, isFalse);
    expect(find.byKey(const ValueKey('subtab-strip')), findsOneWidget);
    expect(
      find.byKey(const ValueKey('subtab-pill-sub-3'), skipOffstage: false),
      findsOneWidget,
    );

    // タッチジェスチャー（左スワイプに割り当てた close-other-tabs）でも一括クローズできる
    final orb = find.byKey(const ValueKey('mobile-gesture-orb-0'));
    final orbCenter = tester.getCenter(orb);
    final g = await tester.startGesture(orbCenter);
    await tester.pump(const Duration(milliseconds: 20));
    await g.moveTo(Offset(orbCenter.dx - 90, orbCenter.dy));
    await tester.pump(const Duration(milliseconds: 20));
    await g.up();
    await tester.pump();

    expect(bskySubCtrl.isDisposed, isTrue);
    expect(bskyMainCtrl.isDisposed, isFalse);
    expect(bskyMainCtrl.isActive, isTrue);
    expect(find.byKey(const ValueKey('subtab-strip')), findsNothing);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });


  test('JevService starts with an empty category and stays inactive until one is entered', () async {
    expect(JevService.defaultCategory, isEmpty);
    expect(JevService.normalizeCategory('   '), isEmpty);
    expect(JevService.isFemalePresetCategory(''), isFalse);

    var loads = 0;
    final jev = JevService(
      inMemoryOnly: true,
      judgeLoader: () {
        loads++;
        return _loadTestJudge();
      },
    );
    expect(jev.category, isEmpty);
    expect(jev.hasCategory, isFalse);
    expect(jev.categoryLabel, '未設定');
    expect(jev.recentCategories, isEmpty);
    expect(jev.showUnknown, isFalse);

    await jev.updateSettings(enabled: true);
    expect(jev.isActive, isFalse);
    expect(jev.jsConfigPayload()['enabled'], isFalse);
    final judged = await jev.judgeAccounts(const [
      JevAccountCandidate(username: 'someone'),
    ]);
    expect(judged, isEmpty);
    expect(loads, 0);

    // 空欄で保存しても「未設定」のまま。最近使った分類にも空文字は入らない
    await jev.updateSettings(category: '  ');
    expect(jev.category, isEmpty);
    expect(jev.recentCategories, isEmpty);

    // API キーなしで分類を入れるだけで有効になる
    await jev.updateSettings(category: 'カフェ');
    expect(jev.isActive, isTrue);
    expect(jev.categoryLabel, 'カフェ');
    expect(jev.recentCategories, ['カフェ']);
  });

  test('JevService clears the old auto-filled 女の子 category only when the filter was not in use', () async {
    // 旧バージョンが自動で保存した「女の子」（フィルタ未使用）は空欄に戻す
    SharedPreferences.setMockInitialValues({
      'omnisns_jev_settings_v1': jsonEncode({
        'apiKey': '',
        'enabled': false,
        'category': '女の子',
        'recentCategories': ['女の子'],
        'threshold': 0.55,
      }),
    });
    final legacyIdle = JevService();
    await legacyIdle.ensureLoaded();
    expect(legacyIdle.category, isEmpty);
    expect(legacyIdle.recentCategories, isEmpty);

    // 旧バージョンでも実際にフィルタ ON で使っていた場合はそのまま維持
    SharedPreferences.setMockInitialValues({
      'omnisns_jev_settings_v1': jsonEncode({
        'apiKey': 'k',
        'enabled': true,
        'category': '女の子',
        'recentCategories': ['女の子'],
      }),
    });
    final legacyActive = JevService();
    await legacyActive.ensureLoaded();
    expect(legacyActive.category, '女の子');
    expect(legacyActive.isActive, isTrue);

    // 新形式で明示的に保存された「女の子」は維持
    SharedPreferences.setMockInitialValues({
      'omnisns_jev_settings_v1': jsonEncode({
        'v': 2,
        'apiKey': '',
        'enabled': false,
        'category': '女の子',
        'recentCategories': ['女の子'],
      }),
    });
    final explicit = JevService();
    await explicit.ensureLoaded();
    expect(explicit.category, '女の子');
    expect(explicit.recentCategories, ['女の子']);

    // API キー未設定で ON のままだった（実際には動いていなかった）設定は、更新後に急に絞り込まないよう OFF にする
    SharedPreferences.setMockInitialValues({
      'omnisns_jev_settings_v1': jsonEncode({
        'v': 2,
        'apiKey': '',
        'enabled': true,
        'category': '女の子',
        'recentCategories': ['女の子'],
      }),
      'omnisns_jev_cache_v1': '{}',
    });
    final keyless = JevService();
    await keyless.ensureLoaded();
    expect(keyless.category, '女の子');
    expect(keyless.enabled, isFalse);
    expect(keyless.isActive, isFalse);
    final prefs = await SharedPreferences.getInstance();
    expect(prefs.containsKey('omnisns_jev_cache_v1'), isFalse);
    final saved = jsonDecode(prefs.getString('omnisns_jev_settings_v1')!) as Map<String, dynamic>;
    expect(saved['v'], 3);
    expect(saved.containsKey('apiKey'), isFalse);
    expect(saved.containsKey('threshold'), isFalse);
    expect(saved['showUnknown'], isFalse);
  });

  testWidgets('Overflow menu keeps only essential items and copies the link of the page actually open', (tester) async {
    SharedPreferences.setMockInitialValues({
      'omnisns_instances_v1': jsonEncode([
        {
          'instanceId': 'ig-main',
          'serviceId': 'instagram',
          'name': 'Instagram',
          'accountLabel': 'メイン',
          'profileName': 'omnisns_ig-main',
          'category': 'major-sns',
          'url': 'https://www.instagram.com/direct/inbox/',
          'colorHex': '#E1306C',
          'badge': 'IG',
          'notificationsEnabled': true,
          'order': 0,
        },
      ]),
      'omnisns_settings_v1': jsonEncode({
        'isDarkMode': true,
        'activeInstanceId': 'ig-main',
        'gesture': {
          'enabled': true,
          'triggerSide': 'right',
          'handleXFraction': 0.90,
          'handleYFraction': 0.62,
          'dockedInHeader': false,
          'gestures': {
            'L': 'copy-url',
          },
        },
      }),
    });
    final copied = <String>[];
    const mgrChannel = MethodChannel('com.pgdarksan.omnisns/webview_manager');
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(mgrChannel, (call) async => true);
    messenger.setMockMethodCallHandler(
      SystemChannels.platform_views,
      (call) async => null,
    );
    messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'Clipboard.setData') {
        copied.add((call.arguments as Map)['text'] as String);
      }
      return null;
    });
    // 各 WebView のネイティブチャネル。getUrl は liveUrl を返す（null なら記録済み URL へフォールバック）
    String? liveUrl;
    final webviewChannels = [
      for (var i = 0; i < 400; i++)
        MethodChannel('com.pgdarksan.omnisns/webview_$i'),
    ];
    for (final ch in webviewChannels) {
      messenger.setMockMethodCallHandler(
        ch,
        (call) async => call.method == 'getUrl' ? liveUrl : null,
      );
    }
    addTearDown(() {
      messenger.setMockMethodCallHandler(mgrChannel, null);
      messenger.setMockMethodCallHandler(SystemChannels.platform_views, null);
      messenger.setMockMethodCallHandler(SystemChannels.platform, null);
      for (final ch in webviewChannels) {
        messenger.setMockMethodCallHandler(ch, null);
      }
    });

    tester.view.physicalSize = const Size(480, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    expect(kMobileGestureActions.any((a) => a.id == 'copy-url'), isTrue);

    await tester.pumpWidget(
      MaterialApp(
        home: HomeScreen(store: AppStore(), onThemeChanged: (_) {}),
      ),
    );
    await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 100)));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    Future<void> openMenu() async {
      await tester.tap(find.byKey(const ValueKey('header-overflow-menu')));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 400));
    }

    // メニューは必要最小限の項目だけ
    await openMenu();
    expect(find.text('このページのリンクをコピー'), findsOneWidget);
    expect(find.text('外部ブラウザで開く'), findsOneWidget);
    expect(find.text('DM/ホーム画面へ戻る'), findsOneWidget);
    expect(find.text('アプリ設定'), findsOneWidget);
    for (final removed in const [
      '戻る',
      '進む',
      '再読み込み',
      'ヘッダーを折り畳む',
      '下部タブを折り畳む',
      'PC版サイトで表示',
      'アカウント条件フィルタ（F/FW）',
      '分類フィルタ（Jev）',
      'タブ休止（メモリ解放）',
      'タッチジェスチャー設定',
      '現在のURLをコピー',
    ]) {
      expect(find.text(removed), findsNothing, reason: removed);
    }

    // メインタブ表示中はメインタブの URL をコピー
    await tester.tap(find.text('このページのリンクをコピー'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    expect(find.textContaining('リンクをコピーしました'), findsOneWidget);
    expect(copied.last, 'https://www.instagram.com/direct/inbox/');

    // リンクから開いた裏タブを表示中は、そのページの URL をコピー（メインタブの URL ではない）
    final igMainCtrl = tester
        .widget<OmniWebViewWidget>(find.byKey(const ValueKey('wv-ig-main')))
        .controller;
    igMainCtrl.onOpenNewTab?.call('https://example.com/glossary/cpu', true);
    await tester.pump();
    expect(find.byKey(const ValueKey('subtab-pill-sub-1')), findsOneWidget);

    await openMenu();
    await tester.tap(find.text('このページのリンクをコピー'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    expect(copied.last, 'https://example.com/glossary/cpu');

    // タブを長押しすると、そのタブのページのリンクをコピー
    await tester.longPress(find.byKey(const ValueKey('subtab-pill-main')));
    await tester.pump();
    expect(copied.last, 'https://www.instagram.com/direct/inbox/');
    await tester.longPress(find.byKey(const ValueKey('subtab-pill-sub-1')));
    await tester.pump();
    expect(copied.last, 'https://example.com/glossary/cpu');

    // タッチジェスチャー（copy-url）でも表示中ページのリンクをコピー
    final countBefore = copied.length;
    final orb = find.byKey(const ValueKey('mobile-gesture-orb-0'));
    final orbCenter = tester.getCenter(orb);
    final g = await tester.startGesture(orbCenter);
    await tester.pump(const Duration(milliseconds: 20));
    await g.moveTo(Offset(orbCenter.dx - 90, orbCenter.dy));
    await tester.pump(const Duration(milliseconds: 20));
    await g.up();
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
    expect(copied.length, countBefore + 1);
    expect(copied.last, 'https://example.com/glossary/cpu');

    // ページ内遷移（SPA）で記録が古くても、WebView が実際に表示中の URL を優先する
    liveUrl = 'https://example.com/glossary/ram';
    await openMenu();
    await tester.tap(find.text('このページのリンクをコピー'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    expect(copied.last, 'https://example.com/glossary/ram');
    liveUrl = null;

    // 分類フィルタ設定シートの分類欄は初期状態で空欄（API キー・費用の欄はない）
    await tester.tap(find.byKey(const ValueKey('jev-filter-chip')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    final catField = find.widgetWithText(TextField, '表示したい分類（自由入力）');
    expect(catField, findsOneWidget);
    expect(tester.widget<TextField>(catField).controller!.text, isEmpty);
    expect(find.text('判定できないアカウントも表示する'), findsOneWidget);
    expect(find.textContaining('API キー'), findsNothing);
    expect(find.textContaining('利用費用'), findsNothing);
    expect(find.text('接続テスト'), findsNothing);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  test('FollowHistoryStore records locked-account attempts, shares vs isolates across accounts, and persists via AppStore', () async {
    SharedPreferences.setMockInitialValues({});
    final store = AppStore();
    final hist = FollowHistoryStore();

    expect(
      detectFollowHistoryPlatformKeyFromUrl('https://www.instagram.com/alice/'),
      'instagram',
    );
    expect(
      detectFollowHistoryPlatformKeyFromUrl('https://www.threads.net/@bob'),
      'threads',
    );
    expect(
      detectFollowHistoryPlatformKeyFromUrl('https://misskey.io/@carol'),
      'host:misskey.io',
    );
    expect(
      detectFollowHistoryPlatformKeyFromUrl('https://accounts.google.com/'),
      isNull,
    );

    final changed = hist.recordTargets(
      platformKey: 'instagram',
      actorId: 'ig-main',
      targets: const [
        FollowHistoryTargetInput(handle: '@Locked_User', status: 'r', force: true),
        FollowHistoryTargetInput(handle: 'followed_one', status: 'f'),
      ],
      nowSecs: 1700000100,
    );
    expect(changed.length, 2);

    final labels = {'ig-main': '@main_acc', 'ig-sub': '@sub_acc'};

    // Sharing ON: ig-sub sees ig-main's targets under "other" with account label
    final sharedSnap = hist.buildJsSnapshot(
      platformKey: 'instagram',
      viewerActorId: 'ig-sub',
      shareAcrossAccounts: true,
      actorLabels: labels,
    );
    expect(sharedSnap['shared'], isTrue);
    expect((sharedSnap['self'] as Map).isEmpty, isTrue);
    final otherMap = sharedSnap['other'] as Map<String, dynamic>;
    expect(otherMap.containsKey('locked_user'), isTrue);
    expect((otherMap['locked_user'] as List)[1], 'r');
    expect((otherMap['locked_user'] as List)[2], ['@main_acc']);

    // Sharing OFF: ig-sub sees strictly nothing from ig-main
    final isolatedSnap = hist.buildJsSnapshot(
      platformKey: 'instagram',
      viewerActorId: 'ig-sub',
      shareAcrossAccounts: false,
      actorLabels: labels,
    );
    expect(isolatedSnap['shared'], isFalse);
    expect((isolatedSnap['other'] as Map).isEmpty, isTrue);

    // Delta respects shareAcrossAccounts
    expect(
      hist.buildJsDeltaForViewer(
        platformKey: 'instagram',
        sourceActorId: 'ig-main',
        viewerActorId: 'ig-sub',
        shareAcrossAccounts: false,
        changedHandles: changed,
        actorLabels: labels,
      ),
      isNull,
    );
    final sharedDelta = hist.buildJsDeltaForViewer(
      platformKey: 'instagram',
      sourceActorId: 'ig-main',
      viewerActorId: 'ig-sub',
      shareAcrossAccounts: true,
      changedHandles: changed,
      actorLabels: labels,
    );
    expect(sharedDelta, isNotNull);
    expect((sharedDelta!['other'] as Map).containsKey('locked_user'), isTrue);

    // Persist roundtrip through AppStore
    await store.saveFollowHistory(hist);
    final reloaded = await store.loadFollowHistory();
    final sum = reloaded.summary(currentActorId: 'ig-main');
    expect(sum.totalUniqueTargets, 2);
    expect(sum.currentAccountTargets, 2);
    expect(sum.platformCount, 1);

    // Clear single actor vs all
    reloaded.recordTargets(
      platformKey: 'instagram',
      actorId: 'ig-sub',
      targets: const [FollowHistoryTargetInput(handle: 'sub_only', status: 'f')],
      nowSecs: 1700000200,
    );
    expect(reloaded.clearActor('ig-main'), 2);
    expect(reloaded.summary(currentActorId: 'ig-main').currentAccountTargets, 0);
    expect(reloaded.summary(currentActorId: 'ig-sub').currentAccountTargets, 1);
    expect(reloaded.clearAll(), 1);
    expect(reloaded.summary().totalRecords, 0);
  });

  test('AppSettings.shareFollowHistoryAcrossAccounts roundtrips JSON and OmniWebViewController dispatches follow history events', () async {
    const def = AppSettings();
    expect(def.shareFollowHistoryAcrossAccounts, isTrue);
    final disabled = def.copyWith(shareFollowHistoryAcrossAccounts: false);
    final rt = AppSettings.fromJson(disabled.toJson());
    expect(rt.shareFollowHistoryAcrossAccounts, isFalse);

    const ch = MethodChannel('com.pgdarksan.omnisns/webview_144');
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(ch, (_) async => null);
    addTearDown(() {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(ch, null);
    });

    final gets = <String>[];
    final records = <(String, String)>[];
    final ctrl = OmniWebViewController(
      initialUrl: 'https://www.instagram.com/',
      profileName: 'omnisns_ig',
      userAgent: buildMobileUserAgent(),
      onFollowHistoryGet: (url) => gets.add(url),
      onFollowHistoryRecord: (url, payload) => records.add((url, payload)),
    );
    ctrl.attachPlatformView(144);

    final codec = const StandardMethodCodec();
    Future<void> sendNative(String method, Map<String, dynamic> args) async {
      final c = Completer<void>();
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .handlePlatformMessage(
        ch.name,
        codec.encodeMethodCall(MethodCall(method, args)),
        (_) => c.complete(),
      );
      await c.future;
    }

    await sendNative('onFollowHistoryGet', {'url': 'https://www.instagram.com/u/'});
    await sendNative('onFollowHistoryRecord', {
      'url': 'https://www.instagram.com/u/',
      'payload': '{"platform":"instagram","targets":[{"handle":"alice","s":"r"}]}',
    });

    expect(gets, ['https://www.instagram.com/u/']);
    expect(records.length, 1);
    expect(records.first.$1, 'https://www.instagram.com/u/');
    expect(records.first.$2, contains('"alice"'));
    ctrl.dispose();
  });

  testWidgets('SettingsScreen toggles shareFollowHistoryAcrossAccounts and refreshes live summaries', (tester) async {
    var afSummary = 'OFF · 初期状態';
    AppSettings? popped;

    await tester.pumpWidget(
      MaterialApp(
        home: Builder(
          builder: (ctx) => Scaffold(
            body: ElevatedButton(
              onPressed: () async {
                popped = await Navigator.of(ctx).push<AppSettings>(
                  MaterialPageRoute(
                    builder: (_) => SettingsScreen(
                      settings: const AppSettings(),
                      onClearAllCookies: () async {},
                      getAccountFilterSummary: () => afSummary,
                      onOpenAccountFilterSettings: () async {
                        afSummary = 'ON · フォロー 100人以上';
                      },
                      getFollowHistorySummary: () => '記録: 3人',
                    ),
                  ),
                );
              },
              child: const Text('open'),
            ),
          ),
        ),
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();

    expect(find.text('OFF · 初期状態'), findsOneWidget);
    // Tap account filter item -> live summary should refresh immediately upon return
    await tester.tap(find.text('アカウント条件フィルタ（F / FW / 片思い）'));
    await tester.pumpAndSettle();
    expect(find.text('ON · フォロー 100人以上'), findsOneWidget);

    // Toggle cross-account sharing OFF and save
    await tester.tap(find.text('一度フォローしたユーザー履歴をアカウント間で共有'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();

    expect(popped, isNotNull);
    expect(popped!.shareFollowHistoryAcrossAccounts, isFalse);
  });

  test('Ledger-backed restart preserves accurate reset times, heals poisoned followEvents, and handles exact expiry & deduction ordering', () {
    const now = 1795400000;
    const windowHours = 24;
    const windowSecs = windowHours * 3600;
    final today = formatLocalYmd(DateTime.now());
    final tOld = now - 5 * 3600;
    final tNew = now - 1800;

    final ledger = FollowSyncLedger(
      accounts: {
        'instagram:alice': AccountFollowLedger(
          date: today,
          devices: {
            'and-1': DeviceFollowEntry(
              today: 2,
              total: 2,
              followEvents: [tOld, tNew],
              updatedAt: tNew,
            ),
          },
        ),
      },
    );

    // 1. v1.8.11 形式（空の followEvents キー省略）からの再起動でも起動時刻イベントを偽造しない
    final fromOmittedKey = ServiceInstance.fromJson(
      {
        'instanceId': 'ig-alice',
        'serviceId': 'instagram',
        'name': 'Instagram',
        'accountLabel': '@alice',
        'profileName': 'omnisns_ig-alice',
        'category': 'major-sns',
        'url': 'https://www.instagram.com/direct/inbox/',
        'colorHex': '#E1306C',
        'badge': 'IG',
        'notificationsEnabled': true,
        'order': 0,
        'followCountToday': 2,
        'followCountTotal': 2,
        'followCountDate': today,
        'detectedHandle': 'alice',
      },
      0,
    );
    expect(fromOmittedKey.followEvents, isEmpty);

    // 2. すでに起動時刻の偽イベントで汚染されていたインスタンスも projectLedgerToInstances で自動修復される
    final poisoned = fromOmittedKey.copyWith(followEvents: [now, now]);
    final (healedList, healedChanged) = projectLedgerToInstances(
      [poisoned],
      ledger,
      today,
      windowHours: windowHours,
      nowSecs: now,
    );
    expect(healedChanged, isTrue);
    final healed = healedList.first;
    expect(healed.followEvents, isEmpty);
    expect(healed.effectiveFollowCountInWindow(windowHours), 2);
    expect(
      healed.effectiveFollowResetTimes(windowHours),
      (tOld + windowSecs, tNew + windowSecs),
    );

    // 3. toJson() は空の followEvents / unfollowEvents キーも常に保持し、再読み込み後も一致する
    final serialized = healed.toJson();
    expect(serialized.containsKey('followEvents'), isTrue);
    expect(serialized.containsKey('unfollowEvents'), isTrue);
    final reloaded = ServiceInstance.fromJson(serialized, 0);
    final (reprojected, _) = projectLedgerToInstances(
      [reloaded],
      ledger,
      today,
      windowHours: windowHours,
      nowSecs: now,
    );
    expect(
      reprojected.first.effectiveFollowResetTimes(windowHours),
      (tOld + windowSecs, tNew + windowSecs),
    );

    // 4. ちょうど t + windowSecs 到達時（cutoff == t）で即座に期限切れになる
    final boundaryAcc = AccountFollowLedger(
      date: today,
      devices: {
        'and-1': DeviceFollowEntry(
          followEvents: [now - 3600, now - 600],
          updatedAt: now - 600,
        ),
      },
    );
    expect(boundaryAcc.effectiveWindowFollowCount(now - 1, 1), 2);
    expect(
      boundaryAcc.effectiveWindowFollowResetTimes(now - 1, 1),
      (now, (now - 600) + 3600),
    );
    expect(boundaryAcc.effectiveWindowFollowCount(now, 1), 1);
    expect(
      boundaryAcc.effectiveWindowFollowResetTimes(now, 1),
      ((now - 600) + 3600, (now - 600) + 3600),
    );

    // 5. 他端末の減算が新規フォローより前・同一秒に存在する場合でも正確なリセット予定を算出する
    final dedBeforeNewer = AccountFollowLedger(
      date: today,
      devices: {
        'win-1': DeviceFollowEntry(
          followEvents: [now - 1800, now - 600, now - 120],
          updatedAt: now - 120,
        ),
        'and-1': DeviceFollowEntry(
          followDeductions: [now - 500],
          updatedAt: now - 500,
        ),
      },
    );
    expect(dedBeforeNewer.effectiveWindowFollowCount(now, 1), 2);
    expect(
      dedBeforeNewer.effectiveWindowFollowResetTimes(now, 1),
      ((now - 1800) + 3600, (now - 120) + 3600),
    );

    final dedSameSecond = AccountFollowLedger(
      date: today,
      devices: {
        'win-1': DeviceFollowEntry(
          followEvents: [now - 600, now - 200],
          updatedAt: now - 200,
        ),
        'and-1': DeviceFollowEntry(
          followDeductions: [now - 600],
          updatedAt: now - 600,
        ),
      },
    );
    expect(dedSameSecond.effectiveWindowFollowCount(now, 1), 1);
    expect(
      dedSameSecond.effectiveWindowFollowResetTimes(now, 1),
      ((now - 200) + 3600, (now - 200) + 3600),
    );
  });

  testWidgets('Follow counter sheet heals poisoned ledger-backed instance on cold start and displays real ledger countdown', (tester) async {
    final nowDt = DateTime.now();
    final today = formatLocalYmd(nowDt);
    final nowSecs = nowDt.millisecondsSinceEpoch ~/ 1000;
    final tOld = nowSecs - 6 * 3600;
    final tNew = nowSecs - 2 * 3600;

    SharedPreferences.setMockInitialValues({
      'omnisns_instances_v1': jsonEncode([
        {
          'instanceId': 'ig-alice',
          'serviceId': 'instagram',
          'name': 'Instagram',
          'accountLabel': '@alice',
          'profileName': 'omnisns_ig-alice',
          'category': 'major-sns',
          'url': 'https://www.instagram.com/direct/inbox/',
          'colorHex': '#E1306C',
          'badge': 'IG',
          'notificationsEnabled': true,
          'order': 0,
          'followCountToday': 2,
          'followCountTotal': 2,
          'followCountDate': today,
          // v1.8.11 以前で起動時刻に汚染された配列が残っていても修復されることを検証
          'followEvents': [nowSecs, nowSecs],
          'detectedHandle': 'alice',
        },
      ]),
      'omnisns_follow_sync_ledger_v1': jsonEncode({
        'version': 1,
        'accounts': {
          'instagram:alice': {
            'date': today,
            'devices': {
              'and-1': {
                'today': 2,
                'total': 2,
                'followEvents': [tOld, tNew],
                'updatedAt': tNew,
              },
            },
          },
        },
      }),
      'omnisns_settings_v1': jsonEncode({
        'isDarkMode': true,
        'activeInstanceId': 'ig-alice',
        'followWindowHours': 24,
      }),
    });
    const mgrChannel = MethodChannel('com.pgdarksan.omnisns/webview_manager');
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(mgrChannel, (call) async => true);
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(SystemChannels.platform_views, (call) async => null);
    addTearDown(() {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(mgrChannel, null);
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(SystemChannels.platform_views, null);
    });

    tester.view.physicalSize = const Size(400, 820);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    final store = AppStore();
    await tester.pumpWidget(
      MaterialApp(
        home: HomeScreen(store: store, onThemeChanged: (_) {}),
      ),
    );
    await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 100)));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    await tester.tap(find.byKey(const ValueKey('follow-counter-chip')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 350));

    final followCountdown = find.byKey(const ValueKey('follow-sheet-reset-countdown'));
    expect(followCountdown, findsOneWidget);
    // 汚染が修復され、6時間前と2時間前の実イベントに基づく「1件減少まで（約18時間）」「全リセット（約22時間）」が表示される
    expect(
      find.descendant(of: followCountdown, matching: find.textContaining('1件減少まで 1')),
      findsOneWidget,
    );
    expect(
      find.descendant(of: followCountdown, matching: find.textContaining('全リセット 2')),
      findsOneWidget,
    );

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets('HomeScreen header add-account sheet lets user choose SNS, restore any archived login, or open a new account', (tester) async {
    SharedPreferences.setMockInitialValues({
      'omnisns_instances_v1': jsonEncode([
        {
          'instanceId': 'ig-main',
          'serviceId': 'instagram',
          'name': 'Instagram',
          'accountLabel': 'メイン',
          'detectedHandle': 'insta_main',
          'profileName': 'omnisns_ig-main',
          'category': 'major-sns',
          'url': 'https://www.instagram.com/direct/inbox/',
          'colorHex': '#E1306C',
          'badge': 'IG',
          'notificationsEnabled': true,
          'order': 0,
        },
        {
          'instanceId': 'bsky-main',
          'serviceId': 'bluesky',
          'name': 'Bluesky',
          'accountLabel': 'メイン',
          'detectedHandle': 'bsky_main',
          'profileName': 'omnisns_bsky-main',
          'category': 'major-sns',
          'url': 'https://bsky.app/messages',
          'colorHex': '#0085FF',
          'badge': 'BS',
          'notificationsEnabled': true,
          'order': 1,
        },
      ]),
      'omnisns_archived_instances_v1': jsonEncode([
        {
          'archivedAt': 1765000000,
          'instance': {
            'instanceId': 'ig-arch-1',
            'serviceId': 'instagram',
            'name': 'Instagram',
            'accountLabel': 'インスタ保存垢',
            'detectedHandle': 'ig_saved',
            'profileName': 'omnisns_ig-arch-1',
            'category': 'major-sns',
            'url': 'https://www.instagram.com/direct/inbox/',
            'colorHex': '#E1306C',
            'badge': 'IG',
            'notificationsEnabled': true,
            'order': 0,
          },
        },
        {
          'archivedAt': 1765000100,
          'instance': {
            'instanceId': 'bsky-arch-1',
            'serviceId': 'bluesky',
            'name': 'Bluesky',
            'accountLabel': 'ブルスカ保存垢',
            'detectedHandle': 'bsky_saved',
            'profileName': 'omnisns_bsky-arch-1',
            'category': 'major-sns',
            'url': 'https://bsky.app/messages',
            'colorHex': '#0085FF',
            'badge': 'BS',
            'notificationsEnabled': true,
            'order': 1,
          },
        },
      ]),
      'omnisns_settings_v1': jsonEncode({
        'isDarkMode': true,
        'activeInstanceId': 'ig-main',
        'headerAccountScope': 'all',
      }),
    });
    const mgrChannel = MethodChannel('com.pgdarksan.omnisns/webview_manager');
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(mgrChannel, (call) async {
      if (call.method == 'isMultiProfileSupported') return true;
      return true;
    });
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(SystemChannels.platform_views, (call) async => null);
    addTearDown(() {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(mgrChannel, null);
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(SystemChannels.platform_views, null);
    });

    tester.view.physicalSize = const Size(760, 860);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    final store = AppStore();
    await tester.pumpWidget(
      MaterialApp(
        home: HomeScreen(store: store, onThemeChanged: (_) {}),
      ),
    );
    await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 100)));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    // 1. ヘッダーの「＋ 追加」を開く
    await tester.tap(find.byKey(const ValueKey('header-add-account-button')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 250));

    expect(find.text('ヘッダーにアカウントを追加'), findsOneWidget);
    expect(find.byKey(const ValueKey('header-add-service-select')), findsOneWidget);
    expect(
      find.byKey(const ValueKey('header-add-option-archived-ig-arch-1')),
      findsOneWidget,
    );
    expect(find.byKey(const ValueKey('header-add-option-new')), findsOneWidget);
    // ログイン記憶が選択されているときは呼び出しボタン横に「削除」ボタンが表示される
    expect(find.byKey(const ValueKey('header-add-delete-btn')), findsOneWidget);
    expect(
      find.descendant(
        of: find.byKey(const ValueKey('header-add-delete-btn')),
        matching: find.text('削除'),
      ),
      findsOneWidget,
    );

    // 「新規アカウントで開く」を選択すると「削除」ボタンが非表示になる
    await tester.tap(find.byKey(const ValueKey('header-add-option-new')));
    await tester.pump();
    expect(find.byKey(const ValueKey('header-add-delete-btn')), findsNothing);

    // 保存済みアカウントを再選択し、「削除」ボタンから完全削除できること
    await tester.tap(
      find.byKey(const ValueKey('header-add-option-archived-ig-arch-1')),
    );
    await tester.pump();
    expect(find.byKey(const ValueKey('header-add-delete-btn')), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('header-add-delete-btn')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 200));
    expect(find.text('ログイン記憶を完全削除'), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('header-add-delete-confirm-btn')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 200));
    expect(
      find.byKey(const ValueKey('header-add-option-archived-ig-arch-1')),
      findsNothing,
    );
    // Instagram の保存済みアカウントが0件になったため「削除」ボタンも非表示になる
    expect(find.byKey(const ValueKey('header-add-delete-btn')), findsNothing);

    // 2. 全SNSのログイン記憶に切り替えて Bluesky の保存済みアカウントを呼び出す
    await tester.tap(find.byKey(const ValueKey('header-add-show-all-archived-btn')));
    await tester.pump();
    expect(
      find.byKey(const ValueKey('header-add-option-archived-bsky-arch-1')),
      findsOneWidget,
    );
    await tester.tap(
      find.byKey(const ValueKey('header-add-option-archived-bsky-arch-1')),
    );
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('header-add-confirm-btn')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 250));

    expect(
      find.byKey(const ValueKey('header-account-pill-bsky-arch-1')),
      findsOneWidget,
    );

    // 3. もう一度開き、SNS選択から Instagram を選んで「新規アカウントで開く」を実行
    await tester.tap(find.byKey(const ValueKey('header-add-account-button')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 250));

    await tester.tap(find.byKey(const ValueKey('header-add-service-select')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 200));
    await tester.tap(find.text('Instagram').last);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 200));

    await tester.tap(find.byKey(const ValueKey('header-add-option-new')));
    await tester.pump();
    expect(find.text('「Instagram」を新規で開く'), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('header-add-confirm-btn')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 250));

    final savedAfterNew = await tester.runAsync(() async {
      await Future<void>.delayed(const Duration(milliseconds: 80));
      final catalog = await store.loadCatalog();
      return store.loadState(catalog.services);
    });
    final igInstances = savedAfterNew!.$2
        .where((i) => i.serviceId == 'instagram')
        .toList();
    expect(igInstances.length, 2);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });
}

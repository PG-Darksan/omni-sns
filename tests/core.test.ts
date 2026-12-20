import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import { CATEGORIES, SERVICE_CATALOG } from '../src/shared/catalog';
import {
  buildUserAgent,
  detectPlatformServiceFromUrl,
  formatArchivedAccountTitle,
  formatResetClock,
  formatResetRemaining,
  getAccountDisplayLabel,
  getCrossServiceAccountDisplayLabel,
  getServiceGroupKey,
  isGenericAccountLabel,
  isSafeFaviconUrl,
  isSameSiteUrl,
  isValidGistId,
  isValidGitHubToken,
  makeBadgeText,
  nextDefaultAccountLabel,
  normalizeServiceUrl,
  parseSharedSyncConfig,
  parseUnreadCountFromTitle,
  shouldOpenInAppPopup,
  sortCatalogServices
} from '../src/shared/url-utils';

test('SERVICE_CATALOG has unique IDs, valid HTTPS URLs, valid categories, and excludes paid-messaging SNS', () => {
  assert.equal(CATEGORIES.length, 5, `Expected 5 categories, got ${CATEGORIES.length}`);
  assert.equal(SERVICE_CATALOG.length, 44, `Expected 44 services, got ${SERVICE_CATALOG.length}`);
  for (const removed of [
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
    'meetup'
  ]) {
    assert.ok(
      !SERVICE_CATALOG.some((s) => s.id === removed),
      `${removed} must not be in SERVICE_CATALOG`
    );
  }

  const categoryIds = new Set(CATEGORIES.map((c) => c.id));
  const seenIds = new Set<string>();

  for (const svc of SERVICE_CATALOG) {
    assert.ok(!seenIds.has(svc.id), `Duplicate service id: ${svc.id}`);
    seenIds.add(svc.id);
    assert.ok(categoryIds.has(svc.category), `Unknown category ${svc.category} on ${svc.id}`);
    assert.ok(normalizeServiceUrl(svc.url)?.startsWith('https://'), `Invalid URL on ${svc.id}: ${svc.url}`);
    assert.ok(normalizeServiceUrl(svc.homeUrl)?.startsWith('https://'), `Invalid homeUrl on ${svc.id}`);
    assert.match(svc.color, /^#[0-9A-Fa-f]{6}$/, `Invalid color on ${svc.id}: ${svc.color}`);
    assert.ok(svc.badge.length >= 1 && svc.badge.length <= 2, `Invalid badge on ${svc.id}: ${svc.badge}`);
  }

  // 無料プランでメッセージ送信できるマッチングサービスのみ収録されていること
  const matchingCount = SERVICE_CATALOG.filter((s) => s.category === 'matching-global').length;
  assert.equal(matchingCount, 5, `Expected 5 free-messaging matching services, got ${matchingCount}`);
});

test('buildUserAgent strips Electron/Edg token and differentiates desktop vs mobile', () => {
  const desktopUa = buildUserAgent('desktop', '136.0.0.0');
  const mobileUa = buildUserAgent('mobile', '136.0.0.0');

  assert.ok(!desktopUa.includes('Electron'));
  assert.ok(!desktopUa.includes('Edg/'));
  assert.ok(desktopUa.includes('Windows NT 10.0'));
  assert.ok(desktopUa.includes('Chrome/136.0.0.0'));

  assert.ok(!mobileUa.includes('Electron'));
  assert.ok(!mobileUa.includes('Edg/'));
  assert.ok(mobileUa.includes('Mobile Safari'));
  assert.ok(mobileUa.includes('Android'));
});

test('normalizeServiceUrl validates and normalizes URLs safely', () => {
  assert.equal(normalizeServiceUrl('bsky.app/messages'), 'https://bsky.app/messages');
  assert.equal(normalizeServiceUrl('https://tinder.com/'), 'https://tinder.com/');
  assert.equal(normalizeServiceUrl('javascript:alert(1)'), null);
  assert.equal(normalizeServiceUrl('file:///C:/Windows/System32'), null);
  assert.equal(normalizeServiceUrl('   '), null);
});

test('parseUnreadCountFromTitle extracts unread badges accurately without profile-age false positives', () => {
  assert.equal(parseUnreadCountFromTitle('(3) Bluesky / Messages'), 3);
  assert.equal(parseUnreadCountFromTitle('(99+) Instagram'), 99);
  assert.equal(parseUnreadCountFromTitle('[12] Discord'), 12);
  assert.equal(parseUnreadCountFromTitle('• Slack - general'), 1);
  assert.equal(parseUnreadCountFromTitle('• (4) Slack'), 4);
  assert.equal(parseUnreadCountFromTitle('(0) Instagram'), 0);
  assert.equal(parseUnreadCountFromTitle('受信トレイ (5) - user@gmail.com'), 5);
  assert.equal(parseUnreadCountFromTitle('Inbox (7) - Gmail'), 7);
  assert.equal(parseUnreadCountFromTitle('Threads - Home'), 0);
  assert.equal(parseUnreadCountFromTitle('Report (2026)'), 0);
  assert.equal(parseUnreadCountFromTitle('さくら (22) (@sakura) • Instagram写真と動画'), 0);
  assert.equal(parseUnreadCountFromTitle('Alice [21] / X'), 0);
});

test('shouldOpenInAppPopup allows OAuth and same-site popups while sending external links out', () => {
  assert.equal(
    shouldOpenInAppPopup('https://accounts.google.com/o/oauth2/auth', 'https://tinder.com/'),
    true
  );
  assert.equal(
    shouldOpenInAppPopup('https://access.line.me/oauth2/v2.1/authorize', 'https://mixi.social/'),
    true
  );
  assert.equal(
    shouldOpenInAppPopup('https://appleid.apple.com/auth/authorize', 'https://bumble.com/app'),
    true
  );
  assert.equal(
    shouldOpenInAppPopup('https://sub.instagram.com/verify', 'https://www.instagram.com/direct/inbox/'),
    true
  );
  assert.equal(
    shouldOpenInAppPopup('https://news.yahoo.co.jp/articles/123', 'https://bsky.app/messages'),
    false
  );
  assert.equal(
    isSameSiteUrl('https://www.threads.net/@alice', 'https://www.threads.com/'),
    true
  );
});

test('makeBadgeText generates concise 2-char badges', () => {
  assert.equal(makeBadgeText('Bluesky'), 'BL');
  assert.equal(makeBadgeText('Steam Chat'), 'SC');
  assert.equal(makeBadgeText('ミクシィ'), 'ミク');
});

test('account grouping and display label helpers work cleanly for multi-account SNS', () => {
  assert.equal(
    getServiceGroupKey({
      serviceId: 'instagram',
      url: 'https://www.instagram.com/direct/inbox/',
      instanceId: 'svc-ig-1'
    }),
    'instagram'
  );
  assert.equal(
    getServiceGroupKey({
      serviceId: 'custom',
      url: 'https://Chat.Example.com/room',
      instanceId: 'svc-c-1'
    }),
    'custom:chat.example.com'
  );

  assert.equal(getAccountDisplayLabel({ name: 'Instagram' }, 0, 'Instagram'), 'メイン');
  assert.equal(getAccountDisplayLabel({ name: 'Instagram (2)' }, 1, 'Instagram'), 'アカウント 2');
  assert.equal(getAccountDisplayLabel({ name: 'Instagram サブ' }, 1, 'Instagram'), 'サブ');
  assert.equal(
    getAccountDisplayLabel({ name: 'Instagram', accountLabel: '仕事用' }, 1, 'Instagram'),
    '仕事用'
  );

  assert.equal(nextDefaultAccountLabel([]), 'メイン');
  assert.equal(nextDefaultAccountLabel(['メイン']), 'アカウント 2');
  assert.equal(nextDefaultAccountLabel(['メイン', 'アカウント 2']), 'アカウント 3');
  assert.equal(nextDefaultAccountLabel(['メイン', 'アカウント 3', '仕事用']), 'アカウント 4');
});

test('detectPlatformServiceFromUrl identifies Instagram opened inside Threads tab', () => {
  assert.equal(
    detectPlatformServiceFromUrl('https://www.instagram.com/alice/followers/'),
    'instagram'
  );
  assert.equal(detectPlatformServiceFromUrl('https://www.threads.com/@alice'), 'threads');
  assert.equal(detectPlatformServiceFromUrl('https://www.threads.net/@alice'), 'threads');
  assert.equal(detectPlatformServiceFromUrl('https://bsky.app/profile/alice.bsky.social'), 'bluesky');
  assert.equal(detectPlatformServiceFromUrl('https://example.com/other'), null);
  assert.equal(detectPlatformServiceFromUrl('javascript://instagram.com/%0aalert(1)'), null);
});

test('security validators block internal Tauri hosts, SVG/script favicons, and sync header/path injection', () => {
  assert.equal(normalizeServiceUrl('http://tauri.localhost/index.html'), null);
  assert.equal(normalizeServiceUrl('https://sub.ipc.localhost/foo'), null);
  assert.equal(normalizeServiceUrl('https://example.com/\r\nX-Inject: 1'), null);
  assert.equal(normalizeServiceUrl('https://example.com/" --arg'), null);

  assert.equal(isSafeFaviconUrl('https://www.instagram.com/favicon.ico'), true);
  assert.equal(isSafeFaviconUrl('data:image/png;base64,iVBORw0KGgo='), true);
  assert.equal(isSafeFaviconUrl('data:image/svg+xml,<svg onload=alert(1)>'), false);
  assert.equal(isSafeFaviconUrl('javascript:alert(1)'), false);
  assert.equal(isSafeFaviconUrl('file:///C:/Windows/win.ini'), false);
  assert.equal(isSafeFaviconUrl('http://tauri.localhost/icon.png'), false);

  assert.equal(isValidGitHubToken('ghp_validToken123456'), true);
  assert.equal(isValidGitHubToken('ghp_bad\r\nX-Evil: 1'), false);
  assert.equal(isValidGitHubToken('ghp_bad token'), false);
  assert.equal(isValidGistId(''), true);
  assert.equal(isValidGistId('gist_abc123-XYZ'), true);
  assert.equal(isValidGistId('../users/me'), false);
  assert.equal(isValidGistId('abc?x=1'), false);

  assert.deepEqual(
    parseSharedSyncConfig('OMNISNS_SYNC_V1:{"token":"ghp_abc123","gistId":"gist_01"}'),
    { token: 'ghp_abc123', gistId: 'gist_01' }
  );
  assert.equal(
    parseSharedSyncConfig('OMNISNS_SYNC_V1:{"token":"ghp_abc\\r\\nEvil: 1","gistId":"gist_01"}'),
    null
  );
  assert.equal(
    parseSharedSyncConfig('OMNISNS_SYNC_V1:{"token":"ghp_abc123","gistId":"../other"}'),
    null
  );
});

test('Windows and Android PROFILE_STATS_JS are valid JS with universal mutual-follow, following-heavy color, and Instagram perf optimizations', () => {
  const winSrc = fs.readFileSync(
    path.resolve(process.cwd(), 'src-tauri/src/platform_win.rs'),
    'utf8'
  );
  const winMatch = /pub const PROFILE_STATS_JS: &str = r#"([\s\S]*?)"#;/.exec(winSrc);
  assert.ok(winMatch, 'Windows PROFILE_STATS_JS must exist');
  const winJs = winMatch[1];
  assert.doesNotThrow(() => new Function(winJs), 'Windows PROFILE_STATS_JS must parse cleanly');

  const ktSrc = fs.readFileSync(
    path.resolve(
      process.cwd(),
      'mobile/android/app/src/main/kotlin/com/pgdarksan/omni_sns_mobile/OmniWebView.kt'
    ),
    'utf8'
  );
  const partRe = /private val PROFILE_STATS_JS_PART_\d+: String = """\r?\n([\s\S]*?)\r?\n"""/g;
  const parts: string[] = [];
  let pm: RegExpExecArray | null;
  while ((pm = partRe.exec(ktSrc)) !== null) {
    assert.ok(
      Buffer.byteLength(pm[1], 'utf8') < 60000,
      'Each Kotlin string literal part must stay safely under JVM 65535-byte CONSTANT_Utf8 limit'
    );
    parts.push(pm[1]);
  }
  assert.ok(parts.length >= 2, 'Android PROFILE_STATS_JS should be split into safe parts');
  const andJs = parts.join('\n');
  assert.doesNotThrow(() => new Function(andJs), 'Android PROFILE_STATS_JS must parse cleanly');

  for (const [label, js] of [
    ['Windows', winJs],
    ['Android', andJs]
  ] as const) {
    // 相互フォロー判定ピル & フォロー中＞フォロワーの色分け
    assert.ok(js.includes('⇄ 相互'), `${label} must render mutual badge`);
    assert.ok(js.includes('→ 片思い'), `${label} must render oneway badge`);
    assert.ok(js.includes('← フォロワー'), `${label} must render follower badge`);
    assert.ok(js.includes('is-following-heavy'), `${label} must highlight following > followers users`);
    assert.ok(js.includes('data-omni-ff-heavy'), `${label} must accent following-heavy rows`);
    // 全SNS対応プラットフォーム判定
    for (const p of ['instagram', 'threads', 'bluesky', 'tiktok', 'mastodon', 'misskey', 'mixi2', 'pixiv', 'facebook', 'generic']) {
      assert.ok(js.includes(`'${p}'`), `${label} must support ${p}`);
    }
    // Instagram パフォーマンス最適化（CDN preconnect / 並列ワーカー / 失敗ルートスキップ / show_many バッチ）
    assert.ok(js.includes('injectInstagramPreconnects'), `${label} must inject Instagram CDN preconnects`);
    assert.ok(js.includes('igConcurrency'), `${label} must use parallel workers on Instagram`);
    assert.ok(js.includes('deadRouteUntil'), `${label} must skip failing Instagram routes`);
    assert.ok(js.includes('/api/v1/friendships/show_many/'), `${label} must batch-fetch Instagram friendships`);
    // 投稿数は取得・表示しない
    assert.ok(!js.includes("parts.push('投稿 '"), `${label} must not display post count in inline badge`);
    // コンパクトなフォロー・フォロワー表記（F/FW）と片思い経過時間メモリ
    assert.ok(js.includes("'/FW'"), `${label} must use compact F/FW inline stats format`);
    assert.ok(!js.includes("parts.push('フォロー '"), `${label} must not use verbose フォロー label in badge`);
    assert.ok(js.includes('FOLLOWED_AT_KEY'), `${label} must persist followed user timestamps`);
    assert.ok(js.includes('formatOnewayElapsedCompact'), `${label} must format oneway elapsed hours`);
    assert.ok(js.includes("totalHours + '時間'"), `${label} must display elapsed hours for oneway follows`);
    // フォロー一覧の行バッジがフォローボタンに隠れないよう配置を調整（PC版レイアウトを狭い画面で表示した時など）
    assert.ok(js.includes('function applyRowBadgePlacements'), `${label} must relocate row badges overlapped by the follow button`);
    assert.ok(js.includes('applyRowBadgePlacements(placements)'), `${label} must apply row badge placements after each list scan`);
    for (const mode of ['is-push', 'is-below', 'is-overlay', 'is-raised']) {
      assert.ok(js.includes(mode), `${label} must style ${mode} row badge placement`);
    }
    assert.ok(js.includes('rowColCache'), `${label} must cache the row text column between scans`);
    assert.ok(js.includes('__omniIsFollowingUser'), `${label} must expose follow-state cache for block-as-unfollow`);
    assert.ok(js.includes('/api/v1/accounts/current_user/'), `${label} must support cookie-based Instagram self-handle fallback`);
    assert.ok(js.includes('extractFetchUrl'), `${label} must extract URLs from URL/Request fetch inputs`);
    assert.ok(js.includes('stripInvisibleChars'), `${label} must strip Unicode bidi isolates from Bluesky handles`);
    assert.ok(js.includes('__omniAccountFilterApplyConfig'), `${label} must expose account condition filter config hook`);
    assert.ok(js.includes('omni-af-active'), `${label} must style account condition filter hiding`);
    assert.ok(js.includes('recordBlueskyProfile'), `${label} must record Bluesky stats by handle and DID`);
  }
});

test('Windows and Android LONG_PRESS_NEW_TAB_JS and JEV_FILTER_JS parse cleanly and fit JVM string limits', () => {
  const winSrc = fs.readFileSync(
    path.resolve(process.cwd(), 'src-tauri/src/platform_win.rs'),
    'utf8'
  );
  const ktSrc = fs.readFileSync(
    path.resolve(
      process.cwd(),
      'mobile/android/app/src/main/kotlin/com/pgdarksan/omni_sns_mobile/OmniWebView.kt'
    ),
    'utf8'
  );

  const winLpMatch = /pub const LONG_PRESS_NEW_TAB_JS: &str = r#"([\s\S]*?)"#;/.exec(winSrc);
  assert.ok(winLpMatch, 'Windows LONG_PRESS_NEW_TAB_JS must exist');
  assert.doesNotThrow(() => new Function(winLpMatch[1]));

  const winJevMatch = /pub const JEV_FILTER_JS: &str = r#"([\s\S]*?)"#;/.exec(winSrc);
  assert.ok(winJevMatch, 'Windows JEV_FILTER_JS must exist');
  assert.doesNotThrow(() => new Function(winJevMatch[1]));

  const ktLpMatch = /val LONG_PRESS_NEW_TAB_JS: String = """\r?\n([\s\S]*?)\r?\n"""/.exec(ktSrc);
  assert.ok(ktLpMatch, 'Android LONG_PRESS_NEW_TAB_JS must exist');
  assert.ok(Buffer.byteLength(ktLpMatch[1], 'utf8') < 60000);
  assert.doesNotThrow(() => new Function(ktLpMatch[1]));

  const jevPartRe = /private val JEV_FILTER_JS_PART_\d+: String = """\r?\n([\s\S]*?)\r?\n"""/g;
  const jevParts: string[] = [];
  let jm: RegExpExecArray | null;
  while ((jm = jevPartRe.exec(ktSrc)) !== null) {
    assert.ok(
      Buffer.byteLength(jm[1], 'utf8') < 60000,
      'Each Kotlin JEV_FILTER_JS part must stay under JVM 65535-byte limit'
    );
    jevParts.push(jm[1]);
  }
  assert.ok(jevParts.length >= 1, 'Android JEV_FILTER_JS parts must exist');
  const andJevJs = jevParts.join('\n');
  assert.doesNotThrow(() => new Function(andJevJs));

  for (const [label, lp, jev] of [
    ['Windows', winLpMatch[1], winJevMatch[1]],
    ['Android', ktLpMatch[1], andJevJs]
  ] as const) {
    assert.ok(lp.includes('omnisns:open-new-tab'), `${label} long-press must support Windows bridge`);
    assert.ok(lp.includes('onOpenNewTab'), `${label} long-press must support Android bridge`);
    assert.ok(jev.includes('__omniJevApplyConfig'), `${label} Jev filter must expose config hook`);
    assert.ok(jev.includes('__omniJevResolve'), `${label} Jev filter must expose batch resolver`);
    assert.ok(jev.includes('omni-jev-active'), `${label} Jev filter must toggle CSS class`);
  }
});

test('Windows and Android FOLLOW_TRACKER_JS parse cleanly, count followed-user blocks as unfollow, and fit JVM string limits', () => {
  const winSrc = fs.readFileSync(
    path.resolve(process.cwd(), 'src-tauri/src/platform_win.rs'),
    'utf8'
  );
  const ktSrc = fs.readFileSync(
    path.resolve(
      process.cwd(),
      'mobile/android/app/src/main/kotlin/com/pgdarksan/omni_sns_mobile/OmniWebView.kt'
    ),
    'utf8'
  );

  const winFtMatch = /pub const FOLLOW_TRACKER_JS: &str = r#"([\s\S]*?)"#;/.exec(winSrc);
  assert.ok(winFtMatch, 'Windows FOLLOW_TRACKER_JS must exist');
  assert.doesNotThrow(() => new Function(winFtMatch[1]), 'Windows FOLLOW_TRACKER_JS must parse cleanly');

  const ktFtMatch = /val FOLLOW_TRACKER_JS: String = """\r?\n([\s\S]*?)\r?\n[ \t]*"""/.exec(ktSrc);
  assert.ok(ktFtMatch, 'Android FOLLOW_TRACKER_JS must exist');
  assert.ok(
    Buffer.byteLength(ktFtMatch[1], 'utf8') < 60000,
    `Android FOLLOW_TRACKER_JS (${Buffer.byteLength(ktFtMatch[1], 'utf8')} bytes) must stay safely under JVM 65535-byte CONSTANT_Utf8 limit`
  );
  assert.doesNotThrow(() => new Function(ktFtMatch[1]), 'Android FOLLOW_TRACKER_JS must parse cleanly');

  for (const [label, js] of [
    ['Windows', winFtMatch[1]],
    ['Android', ktFtMatch[1]]
  ] as const) {
    assert.ok(js.includes('handleBlockCompleted'), `${label} must handle followed-user block as unfollow`);
    assert.ok(js.includes('__omniIsFollowingUser'), `${label} must inspect followed-user cache before counting block`);
    assert.ok(js.includes('friendships\\/(?:create|destroy|block)'), `${label} must detect Instagram/Threads block endpoints`);
    assert.ok(js.includes('app.bsky.graph.block'), `${label} must detect Bluesky block endpoints`);
    assert.ok(js.includes('extractFetchUrl'), `${label} must handle URL/Request objects passed to fetch`);
    assert.ok(js.includes('decodeBytesToString'), `${label} must decode Uint8Array/ArrayBuffer bodies`);
  }
});

test('Bluesky FOLLOW_TRACKER_JS counts URL/Uint8Array/Request rapid follows accurately without drops or post false-positives', async () => {
  const winSrc = fs.readFileSync(
    path.resolve(process.cwd(), 'src-tauri/src/platform_win.rs'),
    'utf8'
  );
  const winFtMatch = /pub const FOLLOW_TRACKER_JS: &str = r#"([\s\S]*?)"#;/.exec(winSrc);
  assert.ok(winFtMatch);

  const posted: Array<{ type: string; source?: string; service?: string }> = [];
  const boundUris: Array<[string, string]> = [];
  const baseFetch = async (input: unknown) => {
    const u = typeof input === 'string' ? input : (input instanceof URL ? input.href : (input as { url?: string })?.url || '');
    const isCreate = u.includes('createRecord');
    return {
      ok: true,
      status: 200,
      clone() {
        return {
          text: async () =>
            isCreate
              ? JSON.stringify({ uri: 'at://did:plc:self/app.bsky.graph.follow/rkey_test_1' })
              : '{}'
        };
      }
    };
  };

  const sandbox: Record<string, unknown> = {
    URL,
    URLSearchParams,
    TextDecoder,
    TextEncoder,
    Uint8Array,
    ArrayBuffer,
    Promise,
    Date,
    setTimeout,
    clearTimeout,
    location: { hostname: 'bsky.app', pathname: '/profile/someone.bsky.social/followers', href: 'https://bsky.app/profile/someone.bsky.social/followers' },
    document: {
      addEventListener() {},
      querySelector() { return null; }
    },
    XMLHttpRequest: undefined,
    chrome: {
      webview: {
        postMessage(raw: string) {
          posted.push(JSON.parse(raw));
        }
      }
    },
    __omniBindBlueskyFollowUri(subject: string, uri: string) {
      boundUris.push([subject, uri]);
    }
  };
  sandbox.window = sandbox;
  sandbox.top = sandbox;
  sandbox.fetch = baseFetch;

  vm.runInNewContext(winFtMatch[1], sandbox);
  const hookedFetch = sandbox.fetch as (input: unknown, init?: unknown) => Promise<unknown>;

  // 1. 連続5人を URL オブジェクト + Uint8Array / string body で素早くフォロー → 5件すべてカウント（取りこぼし無し）
  for (let i = 1; i <= 5; i++) {
    const bodyJson = JSON.stringify({
      repo: 'did:plc:self',
      collection: 'app.bsky.graph.follow',
      record: { subject: `did:plc:user${i}`, createdAt: new Date().toISOString() }
    });
    const body = i % 2 === 1 ? new TextEncoder().encode(bodyJson) : bodyJson;
    await hookedFetch(new URL('https://pds.bsky.network/xrpc/com.atproto.repo.createRecord'), {
      method: 'POST',
      body
    });
  }

  // 2. 本文に "app.bsky.graph.follow" を含む通常投稿（app.bsky.feed.post）は誤カウントしない
  await hookedFetch(new URL('https://pds.bsky.network/xrpc/com.atproto.repo.createRecord'), {
    method: 'POST',
    body: JSON.stringify({
      repo: 'did:plc:self',
      collection: 'app.bsky.feed.post',
      record: { text: 'testing app.bsky.graph.follow mention' }
    })
  });

  // 3. deleteRecord によるアンフォローを正確にカウントし、その直後の同一ユーザー再フォローもカウントする
  sandbox.__omniCanonicalTargetKey = (rawKey: string) =>
    rawKey === 'rkey_test_1' ? 'did:plc:user1' : rawKey;
  await hookedFetch(new URL('https://pds.bsky.network/xrpc/com.atproto.repo.deleteRecord'), {
    method: 'POST',
    body: JSON.stringify({
      repo: 'did:plc:self',
      collection: 'app.bsky.graph.follow',
      rkey: 'rkey_test_1'
    })
  });
  await hookedFetch(new URL('https://pds.bsky.network/xrpc/com.atproto.repo.createRecord'), {
    method: 'POST',
    body: JSON.stringify({
      repo: 'did:plc:self',
      collection: 'app.bsky.graph.follow',
      record: { subject: 'did:plc:user1', createdAt: new Date().toISOString() }
    })
  });

  // 4. applyWrites でフォロー作成
  await hookedFetch(new URL('https://pds.bsky.network/xrpc/com.atproto.repo.applyWrites'), {
    method: 'POST',
    body: JSON.stringify({
      repo: 'did:plc:self',
      writes: [
        {
          $type: 'com.atproto.repo.applyWrites#create',
          collection: 'app.bsky.graph.follow',
          value: { subject: 'did:plc:user6' }
        }
      ]
    })
  });

  await new Promise((r) => setTimeout(r, 20));

  const followEvents = posted.filter((m) => m.type === 'omnisns:follow');
  const unfollowEvents = posted.filter((m) => m.type === 'omnisns:unfollow');
  assert.equal(followEvents.length, 7, `Expected 7 follows (5 initial + 1 re-follow + 1 applyWrites), got ${followEvents.length}`);
  assert.equal(unfollowEvents.length, 1, `Expected 1 unfollow, got ${unfollowEvents.length}`);
  assert.ok(boundUris.length >= 1, 'Expected createRecord follow URI to be bound for rkey resolution');
});

test('PROFILE_STATS_JS account condition filter evaluates F/FW thresholds and following>followers accurately', () => {
  const winSrc = fs.readFileSync(
    path.resolve(process.cwd(), 'src-tauri/src/platform_win.rs'),
    'utf8'
  );
  const winMatch = /pub const PROFILE_STATS_JS: &str = r#"([\s\S]*?)"#;/.exec(winSrc);
  assert.ok(winMatch);

  const sandbox: Record<string, unknown> = {
    URL,
    URLSearchParams,
    Promise,
    Date,
    Set,
    WeakMap,
    setTimeout() { return 1; },
    clearTimeout() {},
    setInterval() { return 1; },
    clearInterval() {},
    CustomEvent: class { constructor(public type: string, public detail?: unknown) {} },
    dispatchEvent() {},
    addEventListener() {},
    location: { hostname: 'bsky.app', pathname: '/profile/someone.bsky.social/followers', search: '', href: 'https://bsky.app/profile/someone.bsky.social/followers' },
    history: { pushState() {}, replaceState() {} },
    document: {
      readyState: 'loading',
      visibilityState: 'visible',
      cookie: '',
      documentElement: {
        classList: { add() {}, remove() {}, contains() { return false; } },
        setAttribute() {},
        appendChild() {}
      },
      head: { appendChild() {} },
      body: { appendChild() {}, querySelectorAll() { return []; } },
      getElementById() { return null; },
      createElement() { return { style: {}, setAttribute() {}, classList: { add() {}, remove() {} } }; },
      querySelector() { return null; },
      querySelectorAll() { return []; },
      addEventListener() {}
    },
    chrome: { webview: { postMessage() {} } },
    fetch: async () => ({ ok: false, status: 500 })
  };
  sandbox.window = sandbox;
  sandbox.top = sandbox;

  vm.runInNewContext(winMatch[1], sandbox);
  const applyCfg = sandbox.__omniAccountFilterApplyConfig as (cfg: Record<string, unknown>) => void;
  const evalFn = sandbox.__omniEvaluateAccountFilter as (entry: Record<string, unknown> | null, handle: string) => string;

  // OFF のときは常に match
  applyCfg({ enabled: false, minFollowing: 100 });
  assert.equal(evalFn({ following: 10, followers: 500 }, 'alice.bsky.social'), 'match');

  // フォロー100〜1000人 + フォロワー50人以上（旧 followingGreaterThanFollowers フラグは無視される）
  applyCfg({
    enabled: true,
    minFollowing: 100,
    maxFollowing: 1000,
    minFollowers: 50,
    maxFollowers: null,
    followingGreaterThanFollowers: true
  });
  assert.equal(evalFn({ following: 200, followers: 100 }, 'match.bsky.social'), 'match');
  assert.equal(evalFn({ following: 99, followers: 50 }, 'lowf.bsky.social'), 'hide');
  assert.equal(evalFn({ following: 1001, followers: 50 }, 'highf.bsky.social'), 'hide');
  assert.equal(evalFn({ following: 200, followers: 49 }, 'lowfw.bsky.social'), 'hide');
  assert.equal(evalFn({ following: 200, followers: 200 }, 'eq.bsky.social'), 'match');
  assert.equal(evalFn({ following: 200, followers: 300 }, 'fwheavy.bsky.social'), 'match');
  assert.equal(evalFn(null, 'pending.bsky.social'), 'pending');

  // 数値範囲が未指定で followingGreaterThanFollowers のみ true の場合は非アクティブ（常に match）
  applyCfg({ enabled: true, followingGreaterThanFollowers: true });
  assert.equal(evalFn({ following: 10, followers: 500 }, 'any.bsky.social'), 'match');

  // 逆転した min/max も自動補正される
  applyCfg({ enabled: true, minFollowing: 300, maxFollowing: 100 });
  assert.equal(evalFn({ following: 200, followers: 999 }, 'mid.bsky.social'), 'match');
  assert.equal(evalFn({ following: 99, followers: 999 }, 'below.bsky.social'), 'hide');
  assert.equal(evalFn({ following: 301, followers: 999 }, 'above.bsky.social'), 'hide');
});

test('catalog reordering and archived account title helpers work cleanly', () => {
  const ordered = sortCatalogServices(
    [
      { id: 'instagram' },
      { id: 'threads' },
      { id: 'bluesky' },
      { id: 'discord' }
    ],
    ['discord', 'bluesky', 'unknown-id', 'bluesky']
  );
  assert.deepEqual(
    ordered.map((s) => s.id),
    ['discord', 'bluesky', 'instagram', 'threads']
  );

  assert.equal(isGenericAccountLabel(''), true);
  assert.equal(isGenericAccountLabel('メイン'), true);
  assert.equal(isGenericAccountLabel('アカウント 3'), true);
  assert.equal(isGenericAccountLabel('仕事用'), false);
  assert.equal(isGenericAccountLabel('@hanako'), false);

  assert.equal(
    formatArchivedAccountTitle({
      name: 'Instagram',
      accountLabel: 'アカウント 3',
      detectedHandle: 'hanako'
    }),
    'Instagram · @hanako'
  );
  assert.equal(
    formatArchivedAccountTitle({
      name: 'Instagram',
      accountLabel: '@hanako',
      detectedHandle: 'hanako'
    }),
    'Instagram · @hanako'
  );
  assert.equal(
    formatArchivedAccountTitle({
      name: 'Instagram',
      accountLabel: 'サブ垢',
      detectedHandle: 'sub_user'
    }),
    'Instagram · サブ垢 (@sub_user)'
  );
  assert.equal(
    getAccountDisplayLabel(
      { name: 'Instagram', accountLabel: 'アカウント 3', detectedHandle: 'hanako' },
      2,
      'Instagram'
    ),
    '@hanako'
  );
});

test('getCrossServiceAccountDisplayLabel differentiates Instagram and Bluesky accounts clearly in header', () => {
  assert.equal(
    getCrossServiceAccountDisplayLabel(
      { name: 'Instagram', accountLabel: 'メイン' },
      0,
      1,
      'Instagram'
    ),
    'Instagram'
  );
  assert.equal(
    getCrossServiceAccountDisplayLabel(
      { name: 'Bluesky', accountLabel: 'メイン', detectedHandle: 'alice.bsky.social' },
      0,
      1,
      'Bluesky'
    ),
    '@alice.bsky.social'
  );
  assert.equal(
    getCrossServiceAccountDisplayLabel(
      { name: 'Instagram', accountLabel: 'サブ垢', detectedHandle: 'sub_ig' },
      1,
      2,
      'Instagram'
    ),
    'サブ垢'
  );
  assert.equal(
    getCrossServiceAccountDisplayLabel(
      { name: 'Instagram', accountLabel: 'メイン' },
      0,
      2,
      'Instagram'
    ),
    'メイン'
  );
});

test('formatResetRemaining and formatResetClock format counter reset countdowns clearly', () => {
  assert.equal(formatResetRemaining(0), 'まもなく');
  assert.equal(formatResetRemaining(-10), 'まもなく');
  assert.equal(formatResetRemaining(45), '45秒');
  assert.equal(formatResetRemaining(15 * 60 + 8), '15分08秒');
  assert.equal(formatResetRemaining(23 * 3600 + 5 * 60), '23時間05分');
  assert.equal(formatResetRemaining(2 * 86400 + 3 * 3600 + 15 * 60), '2日3時間15分');

  const base = new Date(2026, 10, 28, 9, 30, 0);
  const sameDayTarget = Math.floor(new Date(2026, 10, 28, 14, 5, 0).getTime() / 1000);
  const tomorrowTarget = Math.floor(new Date(2026, 10, 29, 8, 15, 0).getTime() / 1000);
  const laterTarget = Math.floor(new Date(2026, 11, 2, 18, 0, 0).getTime() / 1000);
  assert.equal(formatResetClock(sameDayTarget, base), '14:05');
  assert.equal(formatResetClock(tomorrowTarget, base), '明日 08:15');
  assert.equal(formatResetClock(laterTarget, base), '12/2 18:00');
});

test('Windows and Android UNREAD_SYNC_JS parse cleanly, fit JVM limits, and clear stuck Instagram title badges', () => {
  const winSrc = fs.readFileSync(
    path.resolve(process.cwd(), 'src-tauri/src/platform_win.rs'),
    'utf8'
  );
  const ktSrc = fs.readFileSync(
    path.resolve(
      process.cwd(),
      'mobile/android/app/src/main/kotlin/com/pgdarksan/omni_sns_mobile/OmniWebView.kt'
    ),
    'utf8'
  );

  const winMatch = /const UNREAD_SYNC_JS: &str = r#"([\s\S]*?)"#;/.exec(winSrc);
  assert.ok(winMatch, 'Windows UNREAD_SYNC_JS must exist');
  assert.doesNotThrow(() => new Function(winMatch[1]), 'Windows UNREAD_SYNC_JS must parse cleanly');

  const ktMatch = /val UNREAD_SYNC_JS: String = """\r?\n([\s\S]*?)\r?\n[ \t]*"""/.exec(ktSrc);
  assert.ok(ktMatch, 'Android UNREAD_SYNC_JS must exist');
  // Kotlin raw string template `${'$'}` resolves to `$` at runtime
  const andJs = ktMatch[1].replace(/\$\{'\$'\}/g, '$');
  assert.ok(
    Buffer.byteLength(andJs, 'utf8') < 60000,
    'Android UNREAD_SYNC_JS must stay safely under JVM 65535-byte limit'
  );
  assert.doesNotThrow(() => new Function(andJs), 'Android UNREAD_SYNC_JS must parse cleanly');

  // Mock Instagram DOM: title is stuck at "(1) Instagram" while nav icons have 0 unread badges
  const posted: Array<{ type: string; title: string; unreadOverride: number | null; cleared: boolean; rawUnread: number }> = [];
  let nowMs = 1_700_000_000_000;
  const FakeDate = class extends Date {
    static now() {
      return nowMs;
    }
  };
  const navDmLink = {
    getAttribute(attr: string) {
      if (attr === 'aria-label') return 'Direct メッセージ';
      if (attr === 'href') return '/direct/inbox/';
      return null;
    },
    getBoundingClientRect() {
      return { width: 40, height: 40 };
    },
    querySelectorAll() {
      return [];
    }
  };
  const doc: Record<string, unknown> = {
    title: '(1) Instagram',
    hidden: false,
    visibilityState: 'visible',
    readyState: 'complete',
    head: null,
    documentElement: null,
    addEventListener() {},
    querySelectorAll(sel: string) {
      return sel.includes('/direct/inbox') ? [navDmLink] : [];
    }
  };
  const sandbox: Record<string, unknown> = {
    Date: FakeDate,
    Set,
    Math,
    Number,
    String,
    Array,
    RegExp,
    JSON,
    parseInt,
    parseFloat,
    setTimeout: () => 0,
    setInterval: () => 0,
    clearTimeout: () => {},
    location: { hostname: 'www.instagram.com', pathname: '/direct/t/12345/' },
    history: { pushState() {}, replaceState() {} },
    document: doc,
    chrome: {
      webview: {
        postMessage(raw: string) {
          posted.push(JSON.parse(raw));
        }
      }
    },
    addEventListener() {},
    getComputedStyle() {
      return { display: 'block', visibility: 'visible', opacity: '1', backgroundColor: '' };
    }
  };
  sandbox.window = sandbox;

  const winScript = winMatch[1].replace('__OMNI_BRIDGE_TOKEN__', 'tok-test');
  vm.runInNewContext(winScript, sandbox);
  // Immediately on boot (< 1.4s settled) it reports initial title without premature clear
  assert.equal(posted.length, 1);
  assert.equal(posted[0].title, '(1) Instagram');
  assert.equal(posted[0].cleared, false);

  // After 2 seconds viewing /direct/t/12345/ with 0 unread DOM badges, stuck "(1) " is stripped and cleared
  nowMs += 2000;
  (sandbox.__omniCheckUnreadSync as (force: boolean) => void)(false);
  assert.equal(doc.title, 'Instagram');
  assert.equal(posted[posted.length - 1].cleared, true);
  assert.equal(posted[posted.length - 1].unreadOverride, 0);
  assert.equal(posted[posted.length - 1].rawUnread, 1);

  // Inside an iframe (window !== window.top), UNREAD_SYNC_JS exits cleanly without posting
  const iframePosted: unknown[] = [];
  const iframeSandbox: Record<string, unknown> = {
    ...sandbox,
    __omniUnreadSyncInstalled: undefined,
    top: { isTop: true },
    chrome: {
      webview: {
        postMessage(raw: string) {
          iframePosted.push(raw);
        }
      }
    }
  };
  iframeSandbox.window = iframeSandbox;
  vm.runInNewContext(winScript, iframeSandbox);
  assert.equal(iframePosted.length, 0);
  assert.equal(iframeSandbox.__omniUnreadSyncInstalled, undefined);
});

test('Windows and Android PROFILE_STATS_JS preserve locked-account follow attempts on decline and support cross-account share vs isolate', () => {
  const winSrc = fs.readFileSync(
    path.resolve(process.cwd(), 'src-tauri/src/platform_win.rs'),
    'utf8'
  );
  const ktSrc = fs.readFileSync(
    path.resolve(
      process.cwd(),
      'mobile/android/app/src/main/kotlin/com/pgdarksan/omni_sns_mobile/OmniWebView.kt'
    ),
    'utf8'
  );

  const winMatch = /const PROFILE_STATS_JS: &str = r#"([\s\S]*?)"#;/.exec(winSrc);
  assert.ok(winMatch, 'Windows PROFILE_STATS_JS must exist');
  const winScript = winMatch[1].replace('__OMNI_BRIDGE_TOKEN__', 'tok-fh');

  const partRe = /private val PROFILE_STATS_JS_PART_\d+: String = """\r?\n([\s\S]*?)\r?\n"""/g;
  const parts: string[] = [];
  let pm: RegExpExecArray | null;
  while ((pm = partRe.exec(ktSrc)) !== null) {
    parts.push(pm[1]);
  }
  const andScript = parts.join('\n').replace(/\$\{'\$'\}/g, '$').replace('__OMNISNS_FOLLOW_TOKEN__', 'tok-and');

  function runProfileStatsHarness(script: string, mode: 'win' | 'android') {
    const posted: Array<Record<string, unknown>> = [];
    const storageMap = new Map<string, string>();
    const pendingTimers: Array<() => void> = [];
    const docEl = {
      classList: {
        _set: new Set<string>(),
        toggle(c: string, force?: boolean) {
          if (force) this._set.add(c);
          else this._set.delete(c);
        },
        contains(c: string) {
          return this._set.has(c);
        }
      },
      appendChild() {},
      getAttribute() {
        return null;
      }
    };
    const doc: Record<string, unknown> = {
      readyState: 'complete',
      title: 'Instagram',
      head: { appendChild() {} },
      body: {
        appendChild() {},
        querySelectorAll() {
          return [];
        }
      },
      documentElement: docEl,
      getElementById() {
        return null;
      },
      createElement() {
        return {
          id: '',
          textContent: '',
          style: {},
          setAttribute() {},
          appendChild() {}
        };
      },
      querySelector() {
        return null;
      },
      querySelectorAll() {
        return [];
      },
      addEventListener() {}
    };
    const sandbox: Record<string, unknown> = {
      Date,
      Set,
      Map,
      WeakSet,
      WeakMap,
      Math,
      Number,
      String,
      Object,
      Array,
      RegExp,
      JSON,
      URL,
      Promise,
      parseInt,
      parseFloat,
      encodeURIComponent,
      decodeURIComponent,
      setTimeout: (fn: () => void) => {
        pendingTimers.push(fn);
        return pendingTimers.length;
      },
      clearTimeout: () => {},
      setInterval: () => 0,
      clearInterval: () => {},
      requestAnimationFrame: (fn: () => void) => fn(),
      location: {
        hostname: 'www.instagram.com',
        pathname: '/locked_girl/',
        href: 'https://www.instagram.com/locked_girl/',
        origin: 'https://www.instagram.com',
        search: ''
      },
      history: { pushState() {}, replaceState() {} },
      document: doc,
      localStorage: {
        getItem: (k: string) => storageMap.get(k) ?? null,
        setItem: (k: string, v: string) => storageMap.set(k, v),
        removeItem: (k: string) => storageMap.delete(k)
      },
      addEventListener() {},
      dispatchEvent() {},
      CustomEvent: class {
        constructor(public type: string, public detail?: unknown) {}
      },
      MutationObserver: class {
        observe() {}
        disconnect() {}
      },
      fetch: async () => ({
        ok: false,
        status: 404,
        text: async () => '',
        json: async () => ({}),
        headers: { get: () => '' },
        clone() {
          return this;
        }
      }),
      getComputedStyle: () => ({ backgroundColor: 'rgb(0, 0, 0)', color: 'rgb(255, 255, 255)' })
    };
    if (mode === 'win') {
      sandbox.chrome = {
        webview: {
          postMessage(raw: string) {
            posted.push(JSON.parse(raw));
          }
        }
      };
    } else {
      sandbox.OmniFollowChannel = {
        postMessage(raw: string) {
          posted.push(JSON.parse(raw));
        }
      };
    }
    sandbox.window = sandbox;
    sandbox.top = sandbox;
    vm.runInNewContext(script, sandbox);
    return { sandbox, posted, flushTimers: () => { while (pendingTimers.length) pendingTimers.shift()!(); } };
  }

  for (const mode of ['win', 'android'] as const) {
    const { sandbox, posted, flushTimers } = runProfileStatsHarness(
      mode === 'win' ? winScript : andScript,
      mode
    );
    const onFollowAction = sandbox.__omniOnFollowAction as (a: string, k: string, fb: string) => void;
    const getEntry = sandbox.__omniGetFollowHistoryEntry as (u: string) => {
      self: { ts: number; s: string } | null;
      other: { ts: number; s: string; accounts: string[] } | null;
      pendingRequest: boolean;
    } | null;
    const applyHistory = sandbox.__omniFollowHistoryApply as (snap: Record<string, unknown>) => void;
    const deltaHistory = sandbox.__omniFollowHistoryDelta as (delta: Record<string, unknown>) => void;

    assert.equal(typeof onFollowAction, 'function', `${mode}: __omniOnFollowAction exists`);
    assert.equal(typeof getEntry, 'function', `${mode}: __omniGetFollowHistoryEntry exists`);
    assert.equal(typeof applyHistory, 'function', `${mode}: __omniFollowHistoryApply exists`);
    assert.equal(typeof deltaHistory, 'function', `${mode}: __omniFollowHistoryDelta exists`);

    // 1. User attempts to follow a locked account (@locked_girl)
    onFollowAction('follow', '99887766', 'locked_girl');
    flushTimers();
    const afterAttempt = getEntry('locked_girl');
    assert.ok(afterAttempt && afterAttempt.self, `${mode}: locked_girl recorded in self history`);

    // Verify bridge posted follow-history-record to host
    const expectedType = mode === 'win' ? 'omnisns:follow-history-record' : 'follow-history-record';
    assert.ok(
      posted.some((m) => m.type === expectedType),
      `${mode}: must post ${expectedType} to host`
    );

    // 2. Even after unfollow / decline, follow-attempt history MUST remain permanently visible
    onFollowAction('unfollow', '99887766', 'locked_girl');
    const afterDecline = getEntry('locked_girl');
    assert.ok(
      afterDecline && afterDecline.self,
      `${mode}: locked_girl history must persist after unfollow/decline`
    );

    // 3. Cross-account sharing ON: other account's request history appears with account label
    applyHistory({
      platformKey: 'instagram',
      shared: true,
      self: { locked_girl: [1700000100, 'r'] },
      other: { other_locked: [1700000200, 'r', ['@sub_acc']] }
    });
    const sharedOther = getEntry('other_locked');
    assert.ok(sharedOther && sharedOther.other, `${mode}: shared other account history visible`);
    assert.equal(sharedOther!.other!.s, 'r');
    assert.deepEqual(sharedOther!.other!.accounts, ['@sub_acc']);

    // 4. Cross-account sharing OFF: other account's history is strictly hidden, own history remains
    applyHistory({
      platformKey: 'instagram',
      shared: false,
      self: { locked_girl: [1700000100, 'r'] },
      other: {}
    });
    assert.equal(getEntry('other_locked'), null, `${mode}: other history hidden when sharing OFF`);
    const ownStillThere = getEntry('locked_girl');
    assert.ok(ownStillThere && ownStillThere.self && ownStillThere.self.s === 'r');
  }
});

test('JEV_FILTER_JS discards stale in-flight results when category changes mid-request via configEpoch', async () => {
  const winSrc = fs.readFileSync(
    path.resolve(process.cwd(), 'src-tauri/src/platform_win.rs'),
    'utf8'
  );
  const m = /const JEV_FILTER_JS: &str = r#"([\s\S]*?)"#;/.exec(winSrc);
  assert.ok(m, 'JEV_FILTER_JS must exist');
  const script = m[1].replace('__OMNI_BRIDGE_TOKEN__', 'tok-jev');

  const checkRequests: Array<{ reqId: string; candidates: Array<{ u: string }> }> = [];
  const rowAttrs = new Map<string, string>();
  const mockAnchor = {
    getAttribute: (k: string) => (k === 'href' ? '/alice_cat/' : null),
    closest: (sel: string) => (sel.includes('data-omni-ff-row') ? mockRow : null),
    querySelector: () => null,
    textContent: 'alice_cat',
    getBoundingClientRect: () => ({ top: 120, bottom: 160, width: 120, height: 40 })
  };
  const mockRow: Record<string, unknown> = {
    setAttribute: (k: string, v: string) => rowAttrs.set(k, v),
    getAttribute: (k: string) => (k === 'data-omni-ff-row' ? 'alice_cat' : (rowAttrs.get(k) ?? null)),
    hasAttribute: (k: string) => k === 'data-omni-ff-row' || rowAttrs.has(k),
    removeAttribute: (k: string) => rowAttrs.delete(k),
    closest: () => null,
    querySelector: () => mockAnchor,
    querySelectorAll: () => [],
    getBoundingClientRect: () => ({ top: 120, bottom: 168, width: 320, height: 48 })
  };
  const mockDialog = {
    contains: (el: unknown) => el === mockRow || el === mockAnchor,
    getBoundingClientRect: () => ({ top: 0, bottom: 600, width: 400, height: 600 }),
    querySelectorAll: (sel: string) => {
      if (sel.includes('h1') || sel.includes('role="heading"')) {
        return [{
          children: [],
          tagName: 'H2',
          textContent: 'フォロワー',
          getAttribute: () => 'heading',
          getBoundingClientRect: () => ({ top: 20, bottom: 45, width: 120, height: 25 })
        }];
      }
      if (sel.includes('a[href')) return [mockAnchor];
      if (sel.includes('data-omni-ff-row')) return [mockRow];
      if (sel.includes('data-omni-jev-row')) return rowAttrs.has('data-omni-jev-row') ? [mockRow] : [];
      return [];
    },
    querySelector: () => null
  };
  const docEl = {
    classList: {
      toggle() {},
      contains: () => false
    },
    appendChild() {}
  };
  const doc: Record<string, unknown> = {
    readyState: 'complete',
    head: { appendChild() {} },
    body: {
      querySelectorAll: () => [],
      scrollHeight: 600
    },
    documentElement: docEl,
    scrollingElement: { scrollHeight: 600, clientHeight: 600 },
    getElementById: () => null,
    createElement: () => ({ id: '', textContent: '', style: {}, setAttribute() {} }),
    querySelector: () => null,
    querySelectorAll: (sel: string) => {
      if (sel === '[role="dialog"]') return [mockDialog];
      if (sel.includes('data-omni-jev-match')) return [mockRow];
      return [];
    },
    addEventListener() {}
  };
  const sandbox: Record<string, unknown> = {
    Date,
    Set,
    Map,
    WeakSet,
    WeakMap,
    Math,
    Number,
    String,
    Object,
    Array,
    RegExp,
    JSON,
    URL,
    Promise,
    setTimeout: (fn: () => void, ms?: number) => {
      if (!ms || ms <= 30) {
        Promise.resolve().then(fn);
      }
      return 1;
    },
    clearTimeout: () => {},
    location: {
      hostname: 'www.instagram.com',
      pathname: '/target_owner/followers/',
      search: ''
    },
    document: doc,
    addEventListener() {},
    chrome: {
      webview: {
        postMessage(raw: string) {
          const parsed = JSON.parse(raw);
          if (parsed.type === 'omnisns:jev-check') {
            checkRequests.push({ reqId: parsed.reqId, candidates: parsed.candidates });
          }
        }
      }
    },
    MutationObserver: class {
      observe() {}
      disconnect() {}
    },
    getComputedStyle: () => ({ overflowY: 'visible' })
  };
  sandbox.window = sandbox;
  sandbox.top = sandbox;
  vm.runInNewContext(script, sandbox);

  const applyConfig = sandbox.__omniJevApplyConfig as (cfg: Record<string, unknown>) => void;
  const resolveJev = sandbox.__omniJevResolve as (reqId: string, map: Record<string, boolean>) => void;

  // 1. Start filtering for "女の子" -> triggers check request #1
  applyConfig({ enabled: true, category: '女の子', resetJudged: true });
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(checkRequests.length, 1);
  const staleReqId = checkRequests[0].reqId;

  // 2. User switches category to "猫" BEFORE request #1 returns!
  applyConfig({ enabled: true, category: '猫', resetJudged: true });
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(checkRequests.length, 2, 'must immediately send new batch for new category without stalling');
  const freshReqId = checkRequests[1].reqId;

  // 3. Stale request #1 returns true (girl), fresh request #2 returns false (not cat)
  resolveJev(staleReqId, { alice_cat: true });
  await new Promise((r) => setTimeout(r, 10));
  // Stale result must NOT mark alice_cat as matched!
  assert.notEqual(rowAttrs.get('data-omni-jev-match'), '1');

  resolveJev(freshReqId, { alice_cat: false });
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(rowAttrs.get('data-omni-jev-match'), '0');
});

test('Windows UI exposes selectable header add-account modal and omits removed account-filter presets', () => {
  const html = fs.readFileSync(path.resolve(process.cwd(), 'src/renderer/index.html'), 'utf-8');
  const rendererSrc = fs.readFileSync(path.resolve(process.cwd(), 'src/renderer/renderer.ts'), 'utf-8');

  // ヘッダーにアカウントを追加モーダル（SNS選択 + ログイン記憶/新規選択 + 削除ボタン）が存在すること
  assert.ok(html.includes('id="header-add-modal"'));
  assert.ok(html.includes('id="header-add-service-select"'));
  assert.ok(html.includes('id="header-add-options"'));
  assert.ok(html.includes('id="btn-header-add-confirm"'));
  assert.ok(html.includes('id="btn-header-add-delete"'));
  assert.ok(html.includes('>削除</button>'));
  assert.ok(rendererSrc.includes('openHeaderAddModal'));
  assert.ok(rendererSrc.includes('deleteSelectedHeaderAddArchived'));
  assert.ok(rendererSrc.includes('refreshHeaderAddModal'));
  assert.ok(rendererSrc.includes("deleteBtn.textContent = '削除'"));

  // アカウント条件フィルタからフォロー多め・100以上プリセット選択肢が削除されていること
  assert.ok(!html.includes('data-af-preset'));
  assert.ok(!html.includes('af-following-gt-followers'));
  assert.ok(!html.includes('フォロー多めのみ'));
  assert.ok(!html.includes('F 100以上'));
  assert.ok(!rendererSrc.includes('data-af-preset'));
  assert.ok(!rendererSrc.includes('af-following-gt-followers'));

  // 片思い期間（時間）フィルタ UI が追加されていること
  assert.ok(html.includes('id="af-min-oneway-hours"'));
  assert.ok(html.includes('id="af-max-oneway-hours"'));
  assert.ok(html.includes('data-af-oneway-hours="24"'));
  assert.ok(rendererSrc.includes('minOnewayHours'));
  assert.ok(rendererSrc.includes('maxOnewayHours'));
  assert.ok(rendererSrc.includes('syncAccountFilterOnewayChips'));
});

test('Windows and Android PROFILE_STATS_JS evaluate one-way follow duration filter (hours) and Bluesky TID timestamps accurately', () => {
  const winSrc = fs.readFileSync(
    path.resolve(process.cwd(), 'src-tauri/src/platform_win.rs'),
    'utf8'
  );
  const winMatch = /pub const PROFILE_STATS_JS: &str = r#"([\s\S]*?)"#;/.exec(winSrc);
  assert.ok(winMatch, 'Windows PROFILE_STATS_JS must exist');

  const ktSrc = fs.readFileSync(
    path.resolve(
      process.cwd(),
      'mobile/android/app/src/main/kotlin/com/pgdarksan/omni_sns_mobile/OmniWebView.kt'
    ),
    'utf8'
  );
  const partRe = /private val PROFILE_STATS_JS_PART_\d+: String = """\r?\n([\s\S]*?)\r?\n"""/g;
  const parts: string[] = [];
  let pm: RegExpExecArray | null;
  while ((pm = partRe.exec(ktSrc)) !== null) {
    parts.push(pm[1].replace(/\$\{'\$'\}/g, '$'));
  }
  assert.ok(parts.length >= 2, 'Android PROFILE_STATS_JS parts must exist');
  const andJs = parts.join('\n');

  const encodeTid = (ms: number, clockId = 42): string => {
    const alphabet = '234567abcdefghijklmnopqrstuvwxyz';
    let val = (BigInt(ms) * 1000n << 10n) | BigInt(clockId & 0x3ff);
    let out = '';
    for (let i = 0; i < 13; i++) {
      out = alphabet[Number(val & 31n)] + out;
      val >>= 5n;
    }
    return out;
  };

  const makeSandbox = (hostname: string, pathname: string, initialStorage: Record<string, string>) => {
    const store = new Map<string, string>(Object.entries(initialStorage));
    const sandbox: Record<string, unknown> = {
      URL,
      URLSearchParams,
      Promise,
      Date,
      Set,
      WeakMap,
      setTimeout() { return 1; },
      clearTimeout() {},
      setInterval() { return 1; },
      clearInterval() {},
      CustomEvent: class { constructor(public type: string, public detail?: unknown) {} },
      dispatchEvent() {},
      addEventListener() {},
      localStorage: {
        getItem(k: string) { return store.has(k) ? store.get(k)! : null; },
        setItem(k: string, v: string) { store.set(k, String(v)); },
        removeItem(k: string) { store.delete(k); }
      },
      location: { hostname, pathname, search: '', href: `https://${hostname}${pathname}` },
      history: { pushState() {}, replaceState() {} },
      document: {
        readyState: 'loading',
        visibilityState: 'visible',
        cookie: '',
        documentElement: {
          classList: { add() {}, remove() {}, contains() { return false; } },
          setAttribute() {},
          appendChild() {}
        },
        head: { appendChild() {} },
        body: { appendChild() {}, querySelectorAll() { return []; } },
        getElementById() { return null; },
        createElement() { return { style: {}, setAttribute() {}, classList: { add() {}, remove() {} } }; },
        querySelector() { return null; },
        querySelectorAll() { return []; },
        addEventListener() {}
      },
      chrome: { webview: { postMessage() {} } },
      fetch: async () => ({ ok: false, status: 500 })
    };
    sandbox.window = sandbox;
    sandbox.top = sandbox;
    return sandbox;
  };

  const now = Date.now();
  const H = 3600 * 1000;

  for (const [label, js] of [
    ['Windows', winMatch[1]],
    ['Android', andJs]
  ] as const) {
    // 1. Bluesky: TID からのフォロー日時自動デコード + 片思い期間絞り込み
    const bskyStorage = {
      'omnisns_followed_at_v1_bluesky_bsky.app': JSON.stringify({
        'fresh.bsky.social': now - 5 * H,
        'exact24.bsky.social': now - 24 * H - 5000,
        'old48.bsky.social': now - 48 * H,
        'ancient96.bsky.social': now - 96 * H
      })
    };
    const bskySandbox = makeSandbox('bsky.app', '/profile/me.bsky.social/follows', bskyStorage);
    vm.runInNewContext(js, bskySandbox);

    const applyCfg = bskySandbox.__omniAccountFilterApplyConfig as (cfg: Record<string, unknown>) => void;
    const evalFn = bskySandbox.__omniEvaluateAccountFilter as (entry: Record<string, unknown> | null, handle: string) => string;
    const bindUri = bskySandbox.__omniBindBlueskyFollowUri as (handleOrDid: string, uri: string) => void;

    // Bluesky follow URI の TID から 30時間前を自動デコード
    bindUri('tid30.bsky.social', `at://did:plc:self/app.bsky.graph.follow/${encodeTid(now - 30 * H)}`);
    bindUri('tid10.bsky.social', `at://did:plc:self/app.bsky.graph.follow/${encodeTid(now - 10 * H)}`);

    // 24時間以上の片思いのみ表示
    applyCfg({ enabled: true, minOnewayHours: 24 });
    assert.equal(evalFn({ iFollow: true, followsMe: false }, 'fresh.bsky.social'), 'hide', `${label}: 5h < 24h`);
    assert.equal(evalFn({ iFollow: true, followsMe: false }, 'exact24.bsky.social'), 'match', `${label}: 24h >= 24h`);
    assert.equal(evalFn({ iFollow: true, followsMe: false }, 'old48.bsky.social'), 'match', `${label}: 48h >= 24h`);
    assert.equal(evalFn({ iFollow: true, followsMe: false }, 'tid30.bsky.social'), 'match', `${label}: Bluesky TID 30h >= 24h`);
    assert.equal(evalFn({ iFollow: true, followsMe: false }, 'tid10.bsky.social'), 'hide', `${label}: Bluesky TID 10h < 24h`);
    assert.equal(evalFn({ iFollow: true, followsMe: true }, 'old48.bsky.social'), 'hide', `${label}: mutual must hide`);
    assert.equal(evalFn({ iFollow: false, followsMe: true }, 'old48.bsky.social'), 'hide', `${label}: follower-only must hide`);
    assert.equal(evalFn({ iFollow: false, followsMe: false }, 'old48.bsky.social'), 'hide', `${label}: unfollowed must hide`);
    assert.equal(evalFn({ iFollow: true, followsMe: false }, 'nots.bsky.social'), 'hide', `${label}: unrecorded timestamp hides when min > 0`);
    assert.equal(evalFn(null, 'pending.bsky.social'), 'pending', `${label}: unknown relation on Bluesky is pending`);

    // 範囲指定 (逆転入力 72 〜 24 も自動補正されて 24〜72時間 になる)
    applyCfg({ enabled: true, minOnewayHours: 72, maxOnewayHours: 24 });
    assert.equal(evalFn({ iFollow: true, followsMe: false }, 'fresh.bsky.social'), 'hide', `${label}: 5h outside 24-72h`);
    assert.equal(evalFn({ iFollow: true, followsMe: false }, 'old48.bsky.social'), 'match', `${label}: 48h inside 24-72h`);
    assert.equal(evalFn({ iFollow: true, followsMe: false }, 'ancient96.bsky.social'), 'hide', `${label}: 96h outside 24-72h`);

    // 0時間以上 = タイムスタンプ未記録の片思いアカウントもすべて一致
    applyCfg({ enabled: true, minOnewayHours: 0 });
    assert.equal(evalFn({ iFollow: true, followsMe: false }, 'nots.bsky.social'), 'match', `${label}: 0h+ matches all oneway`);
    assert.equal(evalFn({ iFollow: true, followsMe: true }, 'nots.bsky.social'), 'hide', `${label}: 0h+ hides mutual`);

    // F/FW 条件と片思い期間の AND 併用（相互や期間未満は F/FW 未取得でも即 hide）
    applyCfg({ enabled: true, minFollowing: 100, minOnewayHours: 24 });
    assert.equal(evalFn({ following: 200, followers: 50, iFollow: true, followsMe: false }, 'old48.bsky.social'), 'match', `${label}: AND match`);
    assert.equal(evalFn({ following: 50, followers: 50, iFollow: true, followsMe: false }, 'old48.bsky.social'), 'hide', `${label}: AND fails following`);
    assert.equal(evalFn({ iFollow: true, followsMe: false }, 'old48.bsky.social'), 'pending', `${label}: AND pending when F missing`);
    assert.equal(evalFn({ iFollow: true, followsMe: true }, 'old48.bsky.social'), 'hide', `${label}: mutual rejects early without F`);
    assert.equal(evalFn({ iFollow: true, followsMe: false }, 'fresh.bsky.social'), 'hide', `${label}: short oneway rejects early without F`);

    // 2. Instagram (非 Bluesky): フォロー日時未記録ユーザーは followsMe 未取得でも即座に hide（無駄な API 取得を防ぐ）
    const igStorage = {
      'omnisns_followed_at_v1_instagram_www.instagram.com': JSON.stringify({
        ig_old: now - 30 * H,
        ig_new: now - 4 * H
      })
    };
    const igSandbox = makeSandbox('www.instagram.com', '/me/following/', igStorage);
    vm.runInNewContext(js, igSandbox);
    const igApply = igSandbox.__omniAccountFilterApplyConfig as (cfg: Record<string, unknown>) => void;
    const igEval = igSandbox.__omniEvaluateAccountFilter as (entry: Record<string, unknown> | null, handle: string) => string;

    igApply({ enabled: true, minOnewayHours: 24 });
    assert.equal(igEval({ iFollow: true, followsMe: null }, 'ig_unrecorded'), 'hide', `${label}: IG unrecorded hides immediately`);
    assert.equal(igEval({ iFollow: true, followsMe: null }, 'ig_new'), 'hide', `${label}: IG 4h < 24h hides immediately`);
    assert.equal(igEval({ iFollow: true, followsMe: null }, 'ig_old'), 'pending', `${label}: IG 30h awaits followsMe`);
    assert.equal(igEval({ iFollow: true, followsMe: false }, 'ig_old'), 'match', `${label}: IG 30h oneway matches`);
    assert.equal(igEval({ iFollow: true, followsMe: true }, 'ig_old'), 'hide', `${label}: IG 30h mutual hides`);
  }
});



test('category filter runs on-device: no external Jev API, API key, cost UI, or avatar upload remain (Windows & Android)', () => {
  const read = (p: string) => fs.readFileSync(path.resolve(process.cwd(), p), 'utf-8');
  const html = read('src/renderer/index.html');
  const rendererSrc = read('src/renderer/renderer.ts');
  const jevRs = read('src-tauri/src/jev.rs');
  const winSrc = read('src-tauri/src/platform_win.rs');
  const ktSrc = read('mobile/android/app/src/main/kotlin/com/pgdarksan/omni_sns_mobile/OmniWebView.kt');
  const dartSvc = read('mobile/lib/services/jev_service.dart');
  const homeDart = read('mobile/lib/screens/home_screen.dart');

  // 外部 API（TypeSafe / Jev）への通信が残っていないこと
  for (const [label, src] of [
    ['jev.rs', jevRs],
    ['jev_service.dart', dartSvc]
  ] as const) {
    assert.ok(!src.includes('api.typesafe.ai'), `${label} must not call the TypeSafe API`);
    assert.ok(!src.includes('jev-latest'), `${label} must not reference the Jev model`);
  }
  assert.ok(jevRs.includes('LocalJudge'), 'Windows must judge with the on-device LocalJudge');
  assert.ok(dartSvc.includes('LocalJudge'), 'Android must judge with the on-device LocalJudge');

  // 設定画面から API キー・費用・接続テスト・しきい値が消え、「判定できないアカウントも表示」が追加されていること
  for (const id of ['jev-api-key', 'btn-jev-test', 'jev-threshold', 'jev-cost-total', 'btn-jev-reset-usage', 'btn-jev-clear-cache']) {
    assert.ok(!html.includes(`id="${id}"`), `index.html must not contain #${id}`);
    assert.ok(!rendererSrc.includes(`'${id}'`), `renderer.ts must not reference #${id}`);
  }
  assert.ok(html.includes('id="jev-show-unknown"'));
  assert.ok(!html.includes('TypeSafe'));
  assert.ok(!/Jev 分類|Jev（|利用費用|費用 \$/.test(html), 'Windows UI must not mention Jev or cost');
  assert.ok(!/Jev 分類|費用 \$|TypeSafe/.test(rendererSrc), 'Windows renderer must not mention Jev or cost');
  assert.ok(!/'Jev 分類|TypeSafe|利用費用|費用 \$/.test(homeDart), 'Android UI must not mention Jev or cost');

  // 画面側スクリプトがアイコン画像を取得・送信しないこと
  const winJev = /pub const JEV_FILTER_JS: &str = r#"([\s\S]*?)"#;/.exec(winSrc)?.[1] ?? '';
  const andJev = [...ktSrc.matchAll(/private val JEV_FILTER_JS_PART_\d+: String = """\r?\n([\s\S]*?)\r?\n"""/g)]
    .map((m) => m[1])
    .join('\n');
  for (const [label, js] of [
    ['Windows', winJev],
    ['Android', andJev]
  ] as const) {
    assert.ok(js.length > 0, `${label} JEV_FILTER_JS must exist`);
    assert.ok(!js.includes('toDataURL'), `${label} filter must not encode avatars`);
    assert.ok(!js.includes('extractAvatar'), `${label} filter must not extract avatars`);
    assert.ok(js.includes('return { u: x.u, n: x.n, bio: x.bio, p: PLATFORM };'), `${label} filter must send only name/bio`);
  }
});

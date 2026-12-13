import { GestureBoardModal } from './gesture-ui';
import { omniApi } from './omni-api';
import {
  AccountFilterLiveState,
  AccountFilterSettings,
  AddInstancePayload,
  AppConfig,
  ArchivedInstance,
  BrowserTabInfo,
  CatalogService,
  CategoryMeta,
  JevStateSnapshot,
  ServiceCategory,
  ServiceInstance,
  TabRuntimeState,
  UserAgentMode
} from '../shared/types';
import {
  detectPlatformServiceFromUrl,
  formatArchivedAccountTitle,
  formatResetClock,
  formatResetRemaining,
  getAccountDisplayLabel,
  getCrossServiceAccountDisplayLabel,
  getServiceGroupKey,
  isSafeFaviconUrl,
  isValidGistId,
  isValidGitHubToken,
  makeBadgeText,
  nextDefaultAccountLabel,
  normalizeServiceUrl,
  parseSharedSyncConfig,
  sortCatalogServices
} from '../shared/url-utils';

interface ServiceGroup {
  key: string;
  serviceId: string;
  displayName: string;
  color: string;
  badge: string;
  accounts: ServiceInstance[];
}

interface UiState {
  config: AppConfig | null;
  catalog: CatalogService[];
  categories: CategoryMeta[];
  runtimeMap: Map<string, TabRuntimeState>;
  lastActiveByGroup: Map<string, string>;
  closedTabsCount: number;
  gmailOpen: boolean;
  gmailRuntime: BrowserTabInfo | null;
  selectedCatalogCategory: ServiceCategory | 'all' | 'archived';
  catalogSearchQuery: string;
  sidebarFilterQuery: string;
  editingMode: 'create' | 'edit' | null;
  editingInstanceId: string | null;
  editingTemplate: CatalogService | null;
  jev: JevStateSnapshot | null;
  accountFilterLive: AccountFilterLiveState;
}

const JEV_PRESET_CATEGORIES = [
  '女の子',
  'カフェ・グルメ',
  'イラスト・絵師',
  'ペット・動物',
  'ファッション・美容',
  '写真・カメラ'
];

const state: UiState = {
  config: null,
  catalog: [],
  categories: [],
  runtimeMap: new Map(),
  lastActiveByGroup: new Map(),
  closedTabsCount: 0,
  gmailOpen: false,
  gmailRuntime: null,
  selectedCatalogCategory: 'all',
  catalogSearchQuery: '',
  sidebarFilterQuery: '',
  editingMode: null,
  editingInstanceId: null,
  editingTemplate: null,
  jev: null,
  accountFilterLive: { active: false, matched: 0, hidden: 0, pending: 0, autoFetching: false }
};

let toastTimer: number | null = null;
let dragSourceGroupKey: string | null = null;
let dragSourceAccountId: string | null = null;
let dragSourceCatalogId: string | null = null;
let lastScrolledAccountId: string | null = null;
let followModalRefreshTimer: number | null = null;
let followModalTickTimer: number | null = null;
let followModalRefreshing = false;
let gestureModal: GestureBoardModal | null = null;

function el<T extends HTMLElement>(id: string): T {
  const found = document.getElementById(id);
  if (!found) {
    throw new Error(`Missing required element #${id}`);
  }
  return found as T;
}

function showToast(message: string): void {
  const toast = el<HTMLDivElement>('toast');
  toast.textContent = message;
  toast.classList.remove('hidden');
  if (toastTimer !== null) {
    window.clearTimeout(toastTimer);
  }
  toastTimer = window.setTimeout(() => {
    toast.classList.add('hidden');
  }, 2400);
}

let confirmResolver: ((accepted: boolean) => void) | null = null;

function isAnyModalOpen(): boolean {
  return (
    !el('catalog-modal').classList.contains('hidden') ||
    !el('edit-modal').classList.contains('hidden') ||
    !el('settings-modal').classList.contains('hidden') ||
    !el('gesture-modal').classList.contains('hidden') ||
    !el('follow-modal').classList.contains('hidden') ||
    !el('account-filter-modal').classList.contains('hidden') ||
    !el('jev-modal').classList.contains('hidden') ||
    !el('header-add-modal').classList.contains('hidden') ||
    !el('archived-pick-modal').classList.contains('hidden') ||
    !el('confirm-modal').classList.contains('hidden')
  );
}

async function syncOverlayToMain(): Promise<void> {
  await omniApi.setOverlayVisible(isAnyModalOpen());
}

async function resolveConfirmDialog(accepted: boolean): Promise<void> {
  const modal = el<HTMLDivElement>('confirm-modal');
  const dialog = modal.querySelector<HTMLDivElement>('.modal-dialog');
  modal.classList.add('hidden');
  modal.classList.remove('anchored');
  if (dialog) {
    dialog.style.left = '';
    dialog.style.top = '';
  }
  const resolver = confirmResolver;
  confirmResolver = null;
  await syncOverlayToMain();
  resolver?.(accepted);
}

async function openConfirmDialog(options: {
  title: string;
  message: string;
  confirmLabel?: string;
  cancelLabel?: string;
  danger?: boolean;
  anchorEl?: HTMLElement | null;
  anchorPoint?: { x: number; y: number } | null;
}): Promise<boolean> {
  if (confirmResolver) {
    const prev = confirmResolver;
    confirmResolver = null;
    prev(false);
  }
  el<HTMLHeadingElement>('confirm-title').textContent = options.title;
  el<HTMLParagraphElement>('confirm-message').textContent = options.message;
  const okBtn = el<HTMLButtonElement>('btn-confirm-ok');
  okBtn.textContent = options.confirmLabel ?? 'OK';
  okBtn.className = options.danger === false ? 'btn-primary' : 'btn-danger';
  const cancelBtn = el<HTMLButtonElement>('btn-confirm-cancel');
  cancelBtn.textContent = options.cancelLabel ?? 'キャンセル';

  const modal = el<HTMLDivElement>('confirm-modal');
  const dialog = modal.querySelector<HTMLDivElement>('.modal-dialog');
  const anchorRect = options.anchorEl?.getBoundingClientRect() ?? null;
  const hasAnchor = Boolean(
    (anchorRect && (anchorRect.width > 0 || anchorRect.height > 0)) || options.anchorPoint
  );

  modal.classList.toggle('anchored', hasAnchor);
  if (dialog) {
    dialog.style.left = '';
    dialog.style.top = '';
  }

  modal.classList.remove('hidden');

  if (hasAnchor && dialog) {
    const pad = 12;
    const dlgRect = dialog.getBoundingClientRect();
    const dlgW = dlgRect.width || 360;
    const dlgH = dlgRect.height || 170;
    const vw = window.innerWidth;
    const vh = window.innerHeight;

    const refLeft = anchorRect ? anchorRect.left : options.anchorPoint!.x;
    const refRight = anchorRect ? anchorRect.right : options.anchorPoint!.x;
    const refTop = anchorRect ? anchorRect.top : options.anchorPoint!.y;
    const refBottom = anchorRect ? anchorRect.bottom : options.anchorPoint!.y;

    let left: number;
    let top: number;
    const isInSidebar = Boolean(options.anchorEl?.closest('#sidebar'));
    if (isInSidebar) {
      // 左サイドバーの削除ボタン -> ボタンのすぐ右側に配置
      left = refRight + 10;
      top = refTop - 18;
    } else if (refTop < 140) {
      // 上部ヘッダー／ツールバーのボタン -> ボタン直下に配置
      left = refRight - dlgW;
      top = refBottom + 8;
    } else if (refLeft < vw * 0.5) {
      left = refRight + 10;
      top = refTop - 18;
    } else {
      left = refLeft - dlgW - 10;
      top = refTop - 18;
    }

    left = Math.max(pad, Math.min(left, vw - dlgW - pad));
    top = Math.max(pad, Math.min(top, vh - dlgH - pad));
    dialog.style.left = `${Math.round(left)}px`;
    dialog.style.top = `${Math.round(top)}px`;
  }

  await syncOverlayToMain();
  cancelBtn.focus();

  return new Promise<boolean>((resolve) => {
    confirmResolver = resolve;
  });
}

function getCatalogService(serviceId: string): CatalogService | undefined {
  return state.catalog.find((s) => s.id === serviceId);
}

function getActiveInstance(): ServiceInstance | undefined {
  if (!state.config?.settings.activeInstanceId) return undefined;
  return state.config.instances.find(
    (item) => item.instanceId === state.config?.settings.activeInstanceId
  );
}

function recordLastActiveForCurrent(): void {
  const active = getActiveInstance();
  if (!active) return;
  state.lastActiveByGroup.set(getServiceGroupKey(active), active.instanceId);
}

function getServiceGroups(): ServiceGroup[] {
  if (!state.config) return [];
  const groups: ServiceGroup[] = [];
  const groupMap = new Map<string, ServiceGroup>();

  for (const inst of state.config.instances) {
    const key = getServiceGroupKey(inst);
    const existing = groupMap.get(key);
    if (existing) {
      existing.accounts.push(inst);
    } else {
      const catSvc = inst.serviceId !== 'custom' ? getCatalogService(inst.serviceId) : undefined;
      const displayName = catSvc?.name ?? inst.name.replace(/\s*\(\d+\)\s*$/, '').trim();
      const grp: ServiceGroup = {
        key,
        serviceId: inst.serviceId,
        displayName: displayName || inst.name,
        color: inst.color,
        badge: inst.badge,
        accounts: [inst]
      };
      groupMap.set(key, grp);
      groups.push(grp);
    }
  }
  return groups;
}

function getVisibleServiceGroups(): ServiceGroup[] {
  const groups = getServiceGroups();
  const query = state.sidebarFilterQuery.trim().toLowerCase();
  if (!query) return groups;

  return groups.filter((grp) => {
    if (grp.displayName.toLowerCase().includes(query)) return true;
    return grp.accounts.some(
      (inst) =>
        inst.name.toLowerCase().includes(query) ||
        (inst.accountLabel?.toLowerCase().includes(query) ?? false) ||
        inst.url.toLowerCase().includes(query)
    );
  });
}

function getActiveGroup(): ServiceGroup | undefined {
  const active = getActiveInstance();
  if (!active) return undefined;
  const key = getServiceGroupKey(active);
  return getServiceGroups().find((g) => g.key === key);
}

function pickTargetAccountForGroup(group: ServiceGroup): ServiceInstance {
  const rememberedId = state.lastActiveByGroup.get(group.key);
  if (rememberedId) {
    const found = group.accounts.find((a) => a.instanceId === rememberedId);
    if (found) return found;
  }
  return group.accounts[0];
}

async function activateGroup(group: ServiceGroup): Promise<void> {
  const target = pickTargetAccountForGroup(group);
  await omniApi.activateTab(target.instanceId);
}

function applyThemeAndLayout(): void {
  if (!state.config) return;
  const { theme, sidebarWidth } = state.config.settings;
  const headerCollapsed = Boolean(state.config.settings.headerCollapsed);
  const bottomInset = Math.max(
    0,
    Math.min(160, state.config.settings.viewportBottomInset ?? 44)
  );
  document.documentElement.setAttribute('data-theme', theme);
  document.documentElement.style.setProperty('--sidebar-width', `${sidebarWidth}px`);
  document.documentElement.style.setProperty('--viewport-bottom-inset', `${bottomInset}px`);

  const bottomBar = el<HTMLElement>('viewport-bottom-bar');
  bottomBar.classList.toggle('is-compact', bottomInset < 24);
  el<HTMLElement>('bottom-inset-val').textContent = String(bottomInset);

  const mainArea = el<HTMLDivElement>('main-area');
  const active = getActiveInstance();
  const activeTabCount = active ? state.runtimeMap.get(active.instanceId)?.tabs?.length ?? 0 : 0;
  mainArea.classList.toggle('header-collapsed', headerCollapsed);
  mainArea.classList.toggle('has-multi-tabs', activeTabCount >= 2);
  const toggleHeaderBtn = el<HTMLButtonElement>('btn-toggle-header');
  toggleHeaderBtn.textContent = headerCollapsed ? '▼' : '▲';
  toggleHeaderBtn.title = headerCollapsed ? 'ヘッダー項目を展開' : 'ヘッダー項目を折り畳む';
  toggleHeaderBtn.setAttribute(
    'aria-label',
    headerCollapsed ? 'ヘッダー項目を展開' : 'ヘッダー項目を折り畳む'
  );

  const gestureBtn = el<HTMLButtonElement>('btn-gesture-settings');
  const gestureOn = Boolean(state.config.settings.gesture?.enabled);
  gestureBtn.classList.toggle('gesture-on', gestureOn);
  gestureBtn.title = gestureOn
    ? 'マウスジェスチャー設定（有効 · 右ドラッグで操作）'
    : 'マウスジェスチャー設定（無効）';
}

function renderSidebar(): void {
  if (!state.config) return;
  const listEl = el<HTMLDivElement>('service-list');
  const visibleGroups = getVisibleServiceGroups();
  const active = getActiveInstance();
  const activeGroupKey = active ? getServiceGroupKey(active) : null;

  let totalUnread = 0;
  for (const inst of state.config.instances) {
    if (!inst.notificationsEnabled) continue;
    totalUnread += state.runtimeMap.get(inst.instanceId)?.unreadCount ?? 0;
  }

  const totalBadge = el<HTMLSpanElement>('total-unread-badge');
  if (totalUnread > 0) {
    totalBadge.textContent = totalUnread > 99 ? '99+' : String(totalUnread);
    totalBadge.classList.remove('hidden');
  } else {
    totalBadge.classList.add('hidden');
  }

  const archivedCount = state.config?.archivedInstances?.length ?? 0;
  const archivedBadge = el<HTMLSpanElement>('sidebar-archived-badge');
  if (archivedCount > 0) {
    archivedBadge.textContent = archivedCount > 99 ? '99+' : String(archivedCount);
    archivedBadge.classList.remove('hidden');
  } else {
    archivedBadge.classList.add('hidden');
  }

  listEl.innerHTML = '';

  if (visibleGroups.length === 0) {
    const emptyMsg = document.createElement('div');
    emptyMsg.style.padding = '16px 10px';
    emptyMsg.style.color = 'var(--text-muted)';
    emptyMsg.style.fontSize = '12px';
    emptyMsg.style.textAlign = 'center';
    emptyMsg.textContent = state.sidebarFilterQuery
      ? '該当するサービスがありません'
      : '下のボタンからSNSを追加してください';
    listEl.appendChild(emptyMsg);
    return;
  }

  visibleGroups.forEach((group) => {
    const isActiveGroup = group.key === activeGroupKey;
    const primary = isActiveGroup && active ? active : pickTargetAccountForGroup(group);
    const primaryRt = state.runtimeMap.get(primary.instanceId);
    const allSleeping = group.accounts.every(
      (a) => state.runtimeMap.get(a.instanceId)?.isSleeping !== false
    );

    const item = document.createElement('div');
    item.className = 'service-item';
    item.setAttribute('role', 'tab');
    item.setAttribute('aria-selected', String(isActiveGroup));
    item.draggable = !state.sidebarFilterQuery;
    item.dataset.groupKey = group.key;

    if (isActiveGroup) item.classList.add('active');
    if (allSleeping) item.classList.add('sleeping');

    // Drag & drop reorder by SNS group
    item.addEventListener('dragstart', (e) => {
      dragSourceGroupKey = group.key;
      item.classList.add('dragging');
      e.dataTransfer?.setData('text/plain', group.key);
    });
    item.addEventListener('dragend', () => {
      dragSourceGroupKey = null;
      item.classList.remove('dragging');
      listEl.querySelectorAll('.drag-over').forEach((node) => node.classList.remove('drag-over'));
    });
    item.addEventListener('dragover', (e) => {
      if (!dragSourceGroupKey || dragSourceGroupKey === group.key) return;
      e.preventDefault();
      item.classList.add('drag-over');
    });
    item.addEventListener('dragleave', () => {
      item.classList.remove('drag-over');
    });
    item.addEventListener('drop', async (e) => {
      e.preventDefault();
      item.classList.remove('drag-over');
      if (!dragSourceGroupKey || dragSourceGroupKey === group.key) return;

      const allGroups = getServiceGroups();
      const fromIndex = allGroups.findIndex((g) => g.key === dragSourceGroupKey);
      const toIndex = allGroups.findIndex((g) => g.key === group.key);
      if (fromIndex === -1 || toIndex === -1) return;

      const [moved] = allGroups.splice(fromIndex, 1);
      allGroups.splice(toIndex, 0, moved);
      const flattenedIds = allGroups.flatMap((g) => g.accounts.map((a) => a.instanceId));
      await omniApi.reorderTabs(flattenedIds);
    });

    item.addEventListener('click', async () => {
      await activateGroup(group);
    });

    // Avatar
    const avatar = document.createElement('div');
    avatar.className = 'service-avatar';
    avatar.style.background = primary.color;
    const rawFavicon =
      primaryRt?.faviconUrl ??
      group.accounts.map((a) => state.runtimeMap.get(a.instanceId)?.faviconUrl).find(Boolean) ??
      null;
    const groupFavicon = rawFavicon && isSafeFaviconUrl(rawFavicon) ? rawFavicon : null;
    if (groupFavicon) {
      const img = document.createElement('img');
      img.src = groupFavicon;
      img.alt = '';
      img.onerror = () => {
        avatar.textContent = primary.badge;
      };
      avatar.appendChild(img);
    } else {
      avatar.textContent = primary.badge;
    }

    // Meta
    const meta = document.createElement('div');
    meta.className = 'service-meta';

    const nameEl = document.createElement('div');
    nameEl.className = 'service-name';
    nameEl.textContent = group.displayName;

    const subEl = document.createElement('div');
    subEl.className = 'service-sub';
    if (group.accounts.length >= 2) {
      const accTag = document.createElement('span');
      accTag.className = 'tag-mini accent-tag';
      accTag.textContent = `${group.accounts.length}垢`;
      subEl.appendChild(accTag);
    }
    if (primary.uaMode === 'mobile') {
      const uaTag = document.createElement('span');
      uaTag.className = 'tag-mini';
      uaTag.textContent = 'スマホUA';
      subEl.appendChild(uaTag);
    }
    if ((primaryRt?.tabs?.length ?? 0) >= 2) {
      const tabTag = document.createElement('span');
      tabTag.className = 'tag-mini';
      tabTag.textContent = `${primaryRt!.tabs.length}タブ`;
      subEl.appendChild(tabTag);
    }
    if (allSleeping) {
      const sleepTag = document.createElement('span');
      sleepTag.textContent = '休止中';
      subEl.appendChild(sleepTag);
    } else if (primary.muted) {
      const muteTag = document.createElement('span');
      muteTag.textContent = 'ミュート';
      subEl.appendChild(muteTag);
    }

    meta.appendChild(nameEl);
    if (subEl.childNodes.length > 0) {
      meta.appendChild(subEl);
    }

    // Right side (aggregated unread badge + hover actions)
    const right = document.createElement('div');
    right.className = 'service-right';

    let groupUnread = 0;
    for (const acc of group.accounts) {
      if (!acc.notificationsEnabled) continue;
      groupUnread += state.runtimeMap.get(acc.instanceId)?.unreadCount ?? 0;
    }
    if (groupUnread > 0) {
      const badge = document.createElement('span');
      badge.className = 'unread-badge';
      badge.textContent = groupUnread > 99 ? '99+' : String(groupUnread);
      right.appendChild(badge);
    }

    const actions = document.createElement('div');
    actions.className = 'item-actions';

    const editBtn = document.createElement('button');
    editBtn.className = 'mini-action-btn';
    editBtn.title = '名前・URL編集';
    editBtn.textContent = '✎';
    editBtn.addEventListener('click', (e) => {
      e.stopPropagation();
      void openEditModalForExisting(primary, false);
    });

    const delBtn = document.createElement('button');
    delBtn.className = 'mini-action-btn danger';
    delBtn.title =
      group.accounts.length >= 2
        ? `「${group.displayName}」の全${group.accounts.length}アカウントを削除`
        : 'サイドバーから削除';
    delBtn.textContent = '✕';
    delBtn.addEventListener('click', async (e) => {
      e.stopPropagation();
      const msg =
        group.accounts.length >= 2
          ? `「${group.displayName}」（全${group.accounts.length}アカウント）を一覧から削除しますか？\n※ ログイン記憶は保持され、「ログイン記憶」からいつでも呼び出せます。\n※ 特定のアカウントだけ消す場合はヘッダーのアカウントタブから ✕ を押してください。`
          : `「${group.displayName}」を一覧から削除しますか？\n※ ログイン記憶は保持され、「ログイン記憶」からいつでも呼び出せます。`;
      const ok = await openConfirmDialog({
        title: 'サービスを削除',
        message: msg,
        confirmLabel: '削除する',
        danger: true,
        anchorEl: delBtn,
        anchorPoint: { x: e.clientX, y: e.clientY }
      });
      if (!ok) return;
      if (group.accounts.length === 1) {
        await omniApi.removeTab(group.accounts[0].instanceId);
      } else {
        await omniApi.removeTabs(group.accounts.map((a) => a.instanceId));
      }
      showToast(`「${group.displayName}」を削除しました（ログイン記憶は保持）`);
    });

    actions.appendChild(editBtn);
    actions.appendChild(delBtn);
    right.appendChild(actions);

    item.appendChild(avatar);
    item.appendChild(meta);
    item.appendChild(right);
    listEl.appendChild(item);
  });
}

function isHeaderAllAccountsScope(): boolean {
  return state.config?.settings.headerAccountScope !== 'service';
}

function renderAccountBar(): void {
  const stripEl = el<HTMLDivElement>('account-strip');
  const addBtn = el<HTMLButtonElement>('btn-add-account');
  const scopeBtn = el<HTMLButtonElement>('btn-account-scope');

  const active = getActiveInstance();
  const group = getActiveGroup();
  const allGroups = getServiceGroups();
  const allInstances = state.config?.instances ?? [];
  const allScope = isHeaderAllAccountsScope();

  stripEl.innerHTML = '';
  if (!active || !group) {
    addBtn.disabled = true;
    scopeBtn.classList.add('hidden');
    return;
  }

  addBtn.disabled = false;
  addBtn.title = 'ヘッダーにアカウントを追加（SNS・ログイン記憶を選択または新規作成）';

  if (allGroups.length >= 2) {
    scopeBtn.classList.remove('hidden');
    scopeBtn.classList.toggle('scope-all', allScope);
    scopeBtn.textContent = allScope ? '全SNS' : group.badge;
    scopeBtn.title = allScope
      ? `全SNSのアカウントをヘッダーに表示中（クリックで「${group.displayName}」のみに切替）`
      : `「${group.displayName}」のアカウントのみ表示中（クリックで全SNSのアカウントをヘッダーに並べる）`;
  } else {
    scopeBtn.classList.add('hidden');
  }

  const groupByKey = new Map<string, ServiceGroup>();
  for (const g of allGroups) {
    groupByKey.set(g.key, g);
  }

  const targetAccounts = allScope ? allInstances : group.accounts;
  const canDragReorder = targetAccounts.length >= 2;

  targetAccounts.forEach((inst, idx) => {
    const rt = state.runtimeMap.get(inst.instanceId);
    const isCurrent = inst.instanceId === active.instanceId;
    const instGroup = allScope ? (groupByKey.get(getServiceGroupKey(inst)) ?? group) : group;
    const sibIdx = Math.max(
      0,
      instGroup.accounts.findIndex((a) => a.instanceId === inst.instanceId)
    );
    const label = allScope
      ? getCrossServiceAccountDisplayLabel(
          inst,
          sibIdx,
          instGroup.accounts.length,
          instGroup.displayName
        )
      : getAccountDisplayLabel(inst, sibIdx, instGroup.displayName);

    const pill = document.createElement('div');
    pill.className = allScope ? 'account-pill with-svc-badge' : 'account-pill';
    pill.setAttribute('role', 'tab');
    pill.setAttribute('aria-selected', String(isCurrent));
    pill.dataset.instanceId = inst.instanceId;
    if (isCurrent) pill.classList.add('active');
    pill.draggable = canDragReorder;
    const titleHead =
      label === instGroup.displayName ? instGroup.displayName : `${instGroup.displayName} · ${label}`;
    pill.title = `${titleHead}\nクリックで瞬時切替 / ダブルクリックで名前変更${
      canDragReorder ? ' / ドラッグで並び替え' : ''
    }${idx < 9 ? ` (Ctrl+Alt+${idx + 1})` : ''}`;

    pill.addEventListener('click', () => {
      if (!isCurrent || rt?.isSleeping || state.gmailOpen) {
        void omniApi.activateTab(inst.instanceId);
      }
    });
    pill.addEventListener('dblclick', (e) => {
      e.stopPropagation();
      void openEditModalForExisting(inst, true);
    });

    // Drag reorder accounts (across SNS in 'all' mode, or within the same SNS in 'service' mode)
    if (canDragReorder) {
      pill.addEventListener('dragstart', (e) => {
        dragSourceAccountId = inst.instanceId;
        pill.classList.add('dragging');
        e.dataTransfer?.setData('text/plain', inst.instanceId);
      });
      pill.addEventListener('dragend', () => {
        dragSourceAccountId = null;
        pill.classList.remove('dragging');
        stripEl.querySelectorAll('.drag-over').forEach((n) => n.classList.remove('drag-over'));
      });
      pill.addEventListener('dragover', (e) => {
        if (!dragSourceAccountId || dragSourceAccountId === inst.instanceId) return;
        e.preventDefault();
        pill.classList.add('drag-over');
      });
      pill.addEventListener('dragleave', () => {
        pill.classList.remove('drag-over');
      });
      pill.addEventListener('drop', async (e) => {
        e.preventDefault();
        pill.classList.remove('drag-over');
        if (!dragSourceAccountId || dragSourceAccountId === inst.instanceId) return;
        if (allScope) {
          const ids = (state.config?.instances ?? []).map((a) => a.instanceId);
          const fromIdx = ids.indexOf(dragSourceAccountId);
          const toIdx = ids.indexOf(inst.instanceId);
          if (fromIdx === -1 || toIdx === -1) return;
          const [moved] = ids.splice(fromIdx, 1);
          ids.splice(toIdx, 0, moved);
          await omniApi.reorderTabs(ids);
        } else {
          const groupsNow = getServiceGroups();
          const targetGroup = groupsNow.find((g) => g.key === group.key);
          if (!targetGroup) return;
          const fromIdx = targetGroup.accounts.findIndex(
            (a) => a.instanceId === dragSourceAccountId
          );
          const toIdx = targetGroup.accounts.findIndex((a) => a.instanceId === inst.instanceId);
          if (fromIdx === -1 || toIdx === -1) return;
          const [moved] = targetGroup.accounts.splice(fromIdx, 1);
          targetGroup.accounts.splice(toIdx, 0, moved);
          const flattenedIds = groupsNow.flatMap((g) => g.accounts.map((a) => a.instanceId));
          await omniApi.reorderTabs(flattenedIds);
        }
      });
    }

    if (allScope) {
      const svcBadge = document.createElement('span');
      svcBadge.className = `account-pill-svc-badge${rt?.isSleeping !== false ? ' sleeping' : ''}`;
      svcBadge.style.background = inst.color;
      const rawFav = rt?.faviconUrl ?? null;
      const safeFav = rawFav && isSafeFaviconUrl(rawFav) ? rawFav : null;
      if (safeFav) {
        const img = document.createElement('img');
        img.src = safeFav;
        img.alt = '';
        img.onerror = () => {
          svcBadge.textContent = inst.badge;
        };
        svcBadge.appendChild(img);
      } else {
        svcBadge.textContent = inst.badge;
      }
      pill.appendChild(svcBadge);
    }

    const dot = document.createElement('span');
    dot.className = `account-pill-dot ${
      rt?.isLoading ? 'loading' : rt?.isSleeping ? '' : 'ready'
    }`;

    const labelSpan = document.createElement('span');
    labelSpan.className = 'account-pill-label';
    labelSpan.textContent = label;

    pill.appendChild(dot);
    pill.appendChild(labelSpan);

    const subTabCount = rt?.tabs?.length ?? 0;
    if (subTabCount >= 2) {
      const tabBadge = document.createElement('span');
      tabBadge.className = 'account-pill-tabs';
      tabBadge.textContent = `${subTabCount}`;
      tabBadge.title = `このアカウントで ${subTabCount} 枚のタブを開いています`;
      pill.appendChild(tabBadge);
    }

    const unread = inst.notificationsEnabled ? rt?.unreadCount ?? 0 : 0;
    if (unread > 0) {
      const badge = document.createElement('span');
      badge.className = 'account-pill-unread';
      badge.textContent = unread > 99 ? '99+' : String(unread);
      pill.appendChild(badge);
    }

    const actions = document.createElement('span');
    actions.className = 'account-pill-actions';

    const editBtn = document.createElement('button');
    editBtn.type = 'button';
    editBtn.className = 'account-pill-btn';
    editBtn.title = 'アカウント名・設定を編集';
    editBtn.textContent = '✎';
    editBtn.addEventListener('click', (e) => {
      e.stopPropagation();
      void openEditModalForExisting(inst, true);
    });
    actions.appendChild(editBtn);

    const canDelete = allScope ? allInstances.length >= 2 : group.accounts.length >= 2;
    if (canDelete) {
      const delBtn = document.createElement('button');
      delBtn.type = 'button';
      delBtn.className = 'account-pill-btn danger';
      delBtn.title = `アカウント「${titleHead}」を削除`;
      delBtn.textContent = '✕';
      delBtn.addEventListener('click', async (e) => {
        e.stopPropagation();
        const ok = await openConfirmDialog({
          title: 'アカウントを削除',
          message: `「${titleHead}」を削除しますか？\n※ ログイン記憶は保持され、「ログイン記憶」からいつでも呼び出せます。`,
          confirmLabel: '削除する',
          danger: true,
          anchorEl: delBtn,
          anchorPoint: { x: e.clientX, y: e.clientY }
        });
        if (!ok) return;
        await omniApi.removeTab(inst.instanceId);
        showToast(`「${titleHead}」を削除しました（ログイン記憶は保持）`);
      });
      actions.appendChild(delBtn);
    }

    pill.appendChild(actions);
    stripEl.appendChild(pill);
    if (isCurrent && lastScrolledAccountId !== active.instanceId) {
      lastScrolledAccountId = active.instanceId;
      pill.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    }
  });
}

let pendingNewAccountAction: (() => Promise<void>) | null = null;

function formatArchivedTimestamp(unixSecs: number): string {
  if (!unixSecs) return '';
  const d = new Date(unixSecs * 1000);
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, '0');
  const day = String(d.getDate()).padStart(2, '0');
  const hh = String(d.getHours()).padStart(2, '0');
  const mm = String(d.getMinutes()).padStart(2, '0');
  return `${y}/${m}/${day} ${hh}:${mm}`;
}

function getArchivedDisplayTitle(inst: ServiceInstance): string {
  return formatArchivedAccountTitle(inst);
}

function attachArchivedInlineRename(
  inst: ServiceInstance,
  titleEl: HTMLElement,
  onRenamed?: (updated: ServiceInstance) => void
): void {
  const row = document.createElement('div');
  row.className = 'archived-rename-row';

  const input = document.createElement('input');
  input.type = 'text';
  input.className = 'input-compact archived-rename-input';
  input.placeholder = 'アカウント名（例: @username / 仕事用）';
  input.value =
    inst.accountLabel?.trim() || (inst.detectedHandle ? `@${inst.detectedHandle}` : '');

  const saveBtn = document.createElement('button');
  saveBtn.type = 'button';
  saveBtn.className = 'btn-primary btn-xs';
  saveBtn.textContent = '保存';

  const cancelBtn = document.createElement('button');
  cancelBtn.type = 'button';
  cancelBtn.className = 'btn-secondary btn-xs';
  cancelBtn.textContent = '戻す';

  const restoreView = (nextInst: ServiceInstance) => {
    titleEl.textContent = getArchivedDisplayTitle(nextInst);
    titleEl.title = `${getArchivedDisplayTitle(nextInst)}\n${nextInst.url}`;
  };

  const commit = async () => {
    const val = input.value.trim();
    try {
      const updated = await omniApi.renameArchivedTab(inst.instanceId, val);
      restoreView(updated);
      onRenamed?.(updated);
      showToast(`ログイン記憶の名前を「${getArchivedDisplayTitle(updated)}」に更新しました`);
    } catch (err) {
      showToast(String(err));
      restoreView(inst);
    }
  };

  saveBtn.addEventListener('click', (e) => {
    e.stopPropagation();
    void commit();
  });
  cancelBtn.addEventListener('click', (e) => {
    e.stopPropagation();
    restoreView(inst);
  });
  input.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') {
      e.preventDefault();
      e.stopPropagation();
      void commit();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      restoreView(inst);
    }
  });

  row.appendChild(input);
  row.appendChild(saveBtn);
  row.appendChild(cancelBtn);
  titleEl.textContent = '';
  titleEl.appendChild(row);
  input.focus();
  input.select();
}

async function closeArchivedPickModal(): Promise<void> {
  pendingNewAccountAction = null;
  el('archived-pick-modal').classList.add('hidden');
  await syncOverlayToMain();
}

async function openArchivedPickModal(
  serviceName: string,
  candidates: ArchivedInstance[],
  onCreateNew: () => Promise<void>
): Promise<void> {
  pendingNewAccountAction = onCreateNew;
  const remaining = [...candidates];
  el<HTMLHeadingElement>('archived-pick-title').textContent = `「${serviceName}」にアカウントを追加`;

  const renderRows = () => {
    const desc = el<HTMLParagraphElement>('archived-pick-desc');
    const list = el<HTMLDivElement>('archived-pick-list');
    list.innerHTML = '';

    if (remaining.length === 0) {
      desc.textContent = `「${serviceName}」の保存済みログイン記憶はありません。新規アカウントを作成できます。`;
      const empty = document.createElement('div');
      empty.className = 'archived-pick-empty';
      empty.textContent = '保存済みのログイン記憶はすべて削除されました。';
      list.appendChild(empty);
      return;
    }

    desc.textContent = `「${serviceName}」の保存済みログイン記憶が ${remaining.length} 件あります。ログイン済みのまま呼び出すか、新規アカウントを作成できます。`;

    for (const entry of remaining) {
      const inst = entry.instance;
      const row = document.createElement('div');
      row.className = 'archived-pick-row';

      const info = document.createElement('div');
      info.className = 'archived-pick-row-info';

      const title = document.createElement('div');
      title.className = 'archived-pick-row-title';
      title.textContent = getArchivedDisplayTitle(inst);

      const sub = document.createElement('div');
      sub.className = 'archived-pick-row-sub';
      const timeStr = formatArchivedTimestamp(entry.archivedAt);
      sub.textContent = timeStr ? `保存: ${timeStr}` : inst.url;

      info.appendChild(title);
      info.appendChild(sub);

      const actions = document.createElement('div');
      actions.className = 'archived-pick-row-actions';

      const renameBtn = document.createElement('button');
      renameBtn.type = 'button';
      renameBtn.className = 'btn-secondary btn-xs';
      renameBtn.textContent = '✎';
      renameBtn.title = 'アカウント名を編集';
      renameBtn.addEventListener('click', (e) => {
        e.stopPropagation();
        attachArchivedInlineRename(inst, title, (updated) => {
          entry.instance = updated;
        });
      });

      const restoreBtn = document.createElement('button');
      restoreBtn.type = 'button';
      restoreBtn.className = 'btn-primary btn-xs';
      restoreBtn.textContent = '呼び出す';
      restoreBtn.addEventListener('click', async () => {
        try {
          await omniApi.restoreArchivedTab(inst.instanceId);
          await closeArchivedPickModal();
          showToast(`「${getArchivedDisplayTitle(entry.instance)}」をログイン記憶から呼び出しました`);
        } catch (err) {
          showToast(String(err));
        }
      });

      const deleteBtn = document.createElement('button');
      deleteBtn.type = 'button';
      deleteBtn.className = 'btn-secondary btn-xs danger-text header-add-delete-btn';
      deleteBtn.textContent = '削除';
      deleteBtn.title = 'この保存済みアカウント（ログイン記憶）を完全削除';
      deleteBtn.addEventListener('click', async (e) => {
        e.stopPropagation();
        const displayTitle = getArchivedDisplayTitle(entry.instance);
        const ok = await openConfirmDialog({
          title: 'ログイン記憶を完全削除',
          message: `「${displayTitle}」のログイン記憶（Cookie・セッション）を完全に消去しますか？\n※ この操作は取り消せません。`,
          confirmLabel: '削除',
          danger: true,
          anchorEl: deleteBtn,
          anchorPoint: { x: e.clientX, y: e.clientY }
        });
        if (!ok) return;
        try {
          await omniApi.purgeArchivedTab(inst.instanceId);
          const idx = remaining.findIndex((item) => item.instance.instanceId === inst.instanceId);
          if (idx !== -1) {
            remaining.splice(idx, 1);
          }
          renderRows();
          showToast(`「${displayTitle}」のログイン記憶を完全削除しました`);
        } catch (err) {
          showToast(String(err));
        }
      });

      actions.appendChild(renameBtn);
      actions.appendChild(restoreBtn);
      actions.appendChild(deleteBtn);

      row.appendChild(info);
      row.appendChild(actions);
      list.appendChild(row);
    }
  };

  renderRows();
  el('archived-pick-modal').classList.remove('hidden');
  await syncOverlayToMain();
}

const HEADER_ADD_ALL_ARCHIVED_KEY = '__ALL_ARCHIVED__';
const HEADER_ADD_NEW_TARGET = '__NEW__';

interface HeaderServiceOption {
  key: string;
  serviceId: string;
  displayName: string;
  badge: string;
  color: string;
  existingGroup?: ServiceGroup;
  catalogService?: CatalogService;
  archivedTemplate?: ServiceInstance;
  archivedCount: number;
  activeCount: number;
}

let headerAddOptionsCache: HeaderServiceOption[] = [];
let headerAddSelectedServiceKey = '';
let headerAddSelectedTarget = '';

function buildHeaderServiceOptions(): HeaderServiceOption[] {
  const archived = state.config?.archivedInstances ?? [];
  const groups = getServiceGroups();
  const options: HeaderServiceOption[] = [];
  const seenKeys = new Set<string>();

  if (archived.length > 0) {
    options.push({
      key: HEADER_ADD_ALL_ARCHIVED_KEY,
      serviceId: '',
      displayName: '全SNSのログイン記憶',
      badge: '記憶',
      color: '#F59E0B',
      archivedCount: archived.length,
      activeCount: 0
    });
    seenKeys.add(HEADER_ADD_ALL_ARCHIVED_KEY);
  }

  for (const grp of groups) {
    if (seenKeys.has(grp.key)) continue;
    seenKeys.add(grp.key);
    const archCount = archived.filter((a) => getServiceGroupKey(a.instance) === grp.key).length;
    options.push({
      key: grp.key,
      serviceId: grp.serviceId,
      displayName: grp.displayName,
      badge: grp.badge,
      color: grp.color,
      existingGroup: grp,
      catalogService: grp.serviceId !== 'custom' ? getCatalogService(grp.serviceId) : undefined,
      archivedCount: archCount,
      activeCount: grp.accounts.length
    });
  }

  for (const entry of archived) {
    const inst = entry.instance;
    const key = getServiceGroupKey(inst);
    if (seenKeys.has(key)) continue;
    seenKeys.add(key);
    const catSvc = inst.serviceId !== 'custom' ? getCatalogService(inst.serviceId) : undefined;
    const archCount = archived.filter((a) => getServiceGroupKey(a.instance) === key).length;
    const displayName =
      catSvc?.name ?? (inst.name.replace(/\s*\(\d+\)\s*$/, '').trim() || inst.name);
    options.push({
      key,
      serviceId: inst.serviceId,
      displayName,
      badge: catSvc?.badge ?? inst.badge,
      color: catSvc?.color ?? inst.color,
      catalogService: catSvc,
      archivedTemplate: inst,
      archivedCount: archCount,
      activeCount: 0
    });
  }

  const orderedCatalog = sortCatalogServices(state.catalog, state.config?.settings.catalogOrder ?? []);
  for (const svc of orderedCatalog) {
    if (seenKeys.has(svc.id)) continue;
    seenKeys.add(svc.id);
    options.push({
      key: svc.id,
      serviceId: svc.id,
      displayName: svc.name,
      badge: svc.badge,
      color: svc.color,
      catalogService: svc,
      archivedCount: 0,
      activeCount: 0
    });
  }

  return options;
}

function getHeaderAddArchivedFor(serviceKey: string): ArchivedInstance[] {
  const archived = state.config?.archivedInstances ?? [];
  if (serviceKey === HEADER_ADD_ALL_ARCHIVED_KEY) {
    return archived;
  }
  return archived.filter((a) => getServiceGroupKey(a.instance) === serviceKey);
}

function getHeaderAddNextNewLabel(opt: HeaderServiceOption): string {
  const grp = opt.existingGroup;
  if (!grp) return 'メイン';
  const existingLabels = grp.accounts.map((acc, idx) =>
    getAccountDisplayLabel(acc, idx, grp.displayName)
  );
  return nextDefaultAccountLabel(existingLabels);
}

function formatHeaderAddSelectLabel(opt: HeaderServiceOption): string {
  if (opt.key === HEADER_ADD_ALL_ARCHIVED_KEY) {
    return `${opt.displayName}（${opt.archivedCount}件）`;
  }
  const tags: string[] = [];
  if (opt.activeCount > 0) {
    tags.push(opt.activeCount >= 2 ? `${opt.activeCount}垢` : '使用中');
  }
  if (opt.archivedCount > 0) {
    tags.push(`記憶${opt.archivedCount}件`);
  }
  return tags.length > 0 ? `${opt.displayName}（${tags.join(' · ')}）` : opt.displayName;
}

function renderHeaderAddOptions(): void {
  const opt =
    headerAddOptionsCache.find((o) => o.key === headerAddSelectedServiceKey) ??
    headerAddOptionsCache[0];
  if (!opt) return;
  headerAddSelectedServiceKey = opt.key;

  const isAllArchived = opt.key === HEADER_ADD_ALL_ARCHIVED_KEY;
  const allArchived = state.config?.archivedInstances ?? [];
  const matchingArchived = getHeaderAddArchivedFor(opt.key);

  const validTargets = new Set<string>(matchingArchived.map((e) => `RESTORE:${e.instance.instanceId}`));
  if (!isAllArchived) {
    validTargets.add(HEADER_ADD_NEW_TARGET);
  }
  if (!validTargets.has(headerAddSelectedTarget)) {
    if (matchingArchived.length > 0) {
      headerAddSelectedTarget = `RESTORE:${matchingArchived[0].instance.instanceId}`;
    } else if (!isAllArchived) {
      headerAddSelectedTarget = HEADER_ADD_NEW_TARGET;
    } else {
      headerAddSelectedTarget = '';
    }
  }

  el<HTMLDivElement>('header-add-options-label').textContent = isAllArchived
    ? `呼び出すアカウントを選択（${matchingArchived.length}件）`
    : '開くアカウントを選択';

  const listEl = el<HTMLDivElement>('header-add-options');
  listEl.innerHTML = '';

  const updateConfirmButton = () => {
    const confirmBtn = el<HTMLButtonElement>('btn-header-add-confirm');
    const deleteBtn = el<HTMLButtonElement>('btn-header-add-delete');
    const isRestoreSelected = headerAddSelectedTarget.startsWith('RESTORE:');
    confirmBtn.disabled = !headerAddSelectedTarget;
    deleteBtn.classList.toggle('hidden', !isRestoreSelected);
    deleteBtn.disabled = !isRestoreSelected;
    if (isRestoreSelected) {
      confirmBtn.textContent = '選択したアカウントを呼び出す';
    } else if (headerAddSelectedTarget === HEADER_ADD_NEW_TARGET) {
      confirmBtn.textContent = `「${opt.displayName}」を新規で開く`;
    } else {
      confirmBtn.textContent = '開く';
    }
  };

  const makeChoiceRow = (params: {
    targetValue: string;
    badgeText: string;
    badgeColor?: string;
    isNewIcon?: boolean;
    titleText: string;
    subText: string;
    archivedEntry?: ArchivedInstance;
  }) => {
    const selected = headerAddSelectedTarget === params.targetValue;
    const row = document.createElement('div');
    row.className = selected ? 'header-add-option selected' : 'header-add-option';
    row.setAttribute('role', 'radio');
    row.setAttribute('aria-checked', String(selected));
    row.tabIndex = 0;

    const radio = document.createElement('span');
    radio.className = 'header-add-radio';
    radio.setAttribute('aria-hidden', 'true');

    const badge = document.createElement('span');
    badge.className = params.isNewIcon ? 'header-add-badge new-icon' : 'header-add-badge';
    if (params.badgeColor) {
      badge.style.background = params.badgeColor;
    }
    badge.textContent = params.badgeText;

    const info = document.createElement('div');
    info.className = 'header-add-option-info';

    const title = document.createElement('div');
    title.className = 'header-add-option-title';
    title.textContent = params.titleText;

    const sub = document.createElement('div');
    sub.className = 'header-add-option-sub';
    sub.textContent = params.subText;

    info.appendChild(title);
    info.appendChild(sub);

    row.appendChild(radio);
    row.appendChild(badge);
    row.appendChild(info);

    if (params.archivedEntry) {
      const entry = params.archivedEntry;
      const renameBtn = document.createElement('button');
      renameBtn.type = 'button';
      renameBtn.className = 'btn-secondary btn-xs';
      renameBtn.textContent = '✎';
      renameBtn.title = 'アカウント名を編集';
      renameBtn.addEventListener('click', (e) => {
        e.stopPropagation();
        attachArchivedInlineRename(entry.instance, title, (updated) => {
          entry.instance = updated;
        });
      });
      row.appendChild(renameBtn);
    }

    const selectThis = () => {
      headerAddSelectedTarget = params.targetValue;
      listEl.querySelectorAll<HTMLDivElement>('.header-add-option').forEach((n) => {
        const isSelf = n === row;
        n.classList.toggle('selected', isSelf);
        n.setAttribute('aria-checked', String(isSelf));
      });
      updateConfirmButton();
    };

    row.addEventListener('click', selectThis);
    row.addEventListener('dblclick', () => {
      selectThis();
      void confirmHeaderAddSelection();
    });
    row.addEventListener('keydown', (e) => {
      if (e.key === ' ' || e.key === 'Enter') {
        e.preventDefault();
        selectThis();
        if (e.key === 'Enter') {
          void confirmHeaderAddSelection();
        }
      }
    });

    listEl.appendChild(row);
  };

  for (const entry of matchingArchived) {
    const inst = entry.instance;
    const timeStr = formatArchivedTimestamp(entry.archivedAt);
    makeChoiceRow({
      targetValue: `RESTORE:${inst.instanceId}`,
      badgeText: inst.badge,
      badgeColor: inst.color,
      titleText: getArchivedDisplayTitle(inst),
      subText: timeStr ? `ログイン記憶 · 保存: ${timeStr}` : `ログイン記憶 · ${inst.url}`,
      archivedEntry: entry
    });
  }

  if (!isAllArchived) {
    const nextLabel = getHeaderAddNextNewLabel(opt);
    const needsUrl = Boolean(opt.catalogService?.requiresCustomUrl && !opt.existingGroup);
    makeChoiceRow({
      targetValue: HEADER_ADD_NEW_TARGET,
      badgeText: '＋',
      isNewIcon: true,
      titleText: '新規アカウントで開く',
      subText: needsUrl
        ? `「${opt.displayName}」のURLを設定して新しく開く`
        : `「${opt.displayName} / ${nextLabel}」を独立セッションで新規作成`
    });
  }

  const showAllBtn = el<HTMLButtonElement>('btn-header-add-show-all-archived');
  if (!isAllArchived && allArchived.length > 0 && matchingArchived.length < allArchived.length) {
    showAllBtn.textContent = `全SNSのログイン記憶（${allArchived.length}件）から選ぶ`;
    showAllBtn.classList.remove('hidden');
  } else {
    showAllBtn.classList.add('hidden');
  }

  updateConfirmButton();
}

async function closeHeaderAddModal(): Promise<void> {
  el('header-add-modal').classList.add('hidden');
  await syncOverlayToMain();
}

function refreshHeaderAddModal(): void {
  const modal = el('header-add-modal');
  if (modal.classList.contains('hidden')) return;

  headerAddOptionsCache = buildHeaderServiceOptions();
  if (headerAddOptionsCache.length === 0) {
    void closeHeaderAddModal();
    return;
  }

  if (!headerAddOptionsCache.some((o) => o.key === headerAddSelectedServiceKey)) {
    const activeGroup = getActiveGroup();
    headerAddSelectedServiceKey =
      activeGroup && headerAddOptionsCache.some((o) => o.key === activeGroup.key)
        ? activeGroup.key
        : headerAddOptionsCache[0].key;
  }

  const selectEl = el<HTMLSelectElement>('header-add-service-select');
  selectEl.innerHTML = '';
  for (const opt of headerAddOptionsCache) {
    const optionEl = document.createElement('option');
    optionEl.value = opt.key;
    optionEl.textContent = formatHeaderAddSelectLabel(opt);
    selectEl.appendChild(optionEl);
  }
  selectEl.value = headerAddSelectedServiceKey;

  renderHeaderAddOptions();
}

async function deleteSelectedHeaderAddArchived(event?: MouseEvent): Promise<void> {
  const target = headerAddSelectedTarget;
  if (!target.startsWith('RESTORE:')) return;
  const instanceId = target.substring('RESTORE:'.length);
  const entry = (state.config?.archivedInstances ?? []).find(
    (a) => a.instance.instanceId === instanceId
  );
  if (!entry) return;
  const displayTitle = getArchivedDisplayTitle(entry.instance);
  const deleteBtn = el<HTMLButtonElement>('btn-header-add-delete');
  const ok = await openConfirmDialog({
    title: 'ログイン記憶を完全削除',
    message: `「${displayTitle}」のログイン記憶（Cookie・セッション）を完全に消去しますか？\n※ この操作は取り消せません。`,
    confirmLabel: '削除',
    danger: true,
    anchorEl: deleteBtn,
    anchorPoint: event ? { x: event.clientX, y: event.clientY } : null
  });
  if (!ok) return;
  try {
    await omniApi.purgeArchivedTab(instanceId);
    if (state.config) {
      state.config = {
        ...state.config,
        archivedInstances: (state.config.archivedInstances ?? []).filter(
          (a) => a.instance.instanceId !== instanceId
        )
      };
    }
    refreshHeaderAddModal();
    showToast(`「${displayTitle}」のログイン記憶を完全削除しました`);
  } catch (err) {
    showToast(String(err));
  }
}

async function openHeaderAddModal(): Promise<void> {
  headerAddOptionsCache = buildHeaderServiceOptions();
  if (headerAddOptionsCache.length === 0) {
    await openCatalogModal('all');
    return;
  }

  const activeGroup = getActiveGroup();
  headerAddSelectedServiceKey =
    activeGroup && headerAddOptionsCache.some((o) => o.key === activeGroup.key)
      ? activeGroup.key
      : headerAddOptionsCache[0].key;
  headerAddSelectedTarget = '';

  const selectEl = el<HTMLSelectElement>('header-add-service-select');
  selectEl.innerHTML = '';
  for (const opt of headerAddOptionsCache) {
    const optionEl = document.createElement('option');
    optionEl.value = opt.key;
    optionEl.textContent = formatHeaderAddSelectLabel(opt);
    selectEl.appendChild(optionEl);
  }
  selectEl.value = headerAddSelectedServiceKey;

  renderHeaderAddOptions();
  el('header-add-modal').classList.remove('hidden');
  await syncOverlayToMain();
  selectEl.focus();
}

async function createNewAccountForHeaderOption(opt: HeaderServiceOption): Promise<void> {
  const existingGroup = opt.existingGroup;
  if (existingGroup) {
    const base = existingGroup.accounts[0];
    const nextLabel = getHeaderAddNextNewLabel(opt);
    const catalogSvc = opt.catalogService;
    const targetUrl =
      catalogSvc && !catalogSvc.requiresCustomUrl ? catalogSvc.url : base.url;
    await omniApi.addTab({
      serviceId: base.serviceId,
      name: existingGroup.displayName,
      accountLabel: nextLabel,
      category: base.category,
      url: targetUrl,
      color: base.color,
      badge: base.badge,
      uaMode: base.uaMode
    });
    showToast(`「${existingGroup.displayName} / ${nextLabel}」を新規で開きました`);
    return;
  }

  const catSvc = opt.catalogService;
  if (catSvc) {
    if (catSvc.requiresCustomUrl) {
      await openEditModalForTemplate(catSvc, 0, 'メイン');
      return;
    }
    await omniApi.addTab({
      serviceId: catSvc.id,
      name: catSvc.name,
      accountLabel: 'メイン',
      category: catSvc.category,
      url: catSvc.url,
      color: catSvc.color,
      badge: catSvc.badge,
      uaMode: catSvc.defaultUa
    });
    showToast(`「${catSvc.name} / メイン」を新規で開きました`);
    return;
  }

  const tpl = opt.archivedTemplate;
  if (tpl) {
    await omniApi.addTab({
      serviceId: tpl.serviceId,
      name: opt.displayName,
      accountLabel: 'メイン',
      category: tpl.category,
      url: tpl.url,
      color: tpl.color,
      badge: tpl.badge,
      uaMode: tpl.uaMode
    });
    showToast(`「${opt.displayName} / メイン」を新規で開きました`);
  }
}

async function confirmHeaderAddSelection(): Promise<void> {
  const target = headerAddSelectedTarget;
  const opt = headerAddOptionsCache.find((o) => o.key === headerAddSelectedServiceKey);
  if (!target) return;

  if (target.startsWith('RESTORE:')) {
    const instanceId = target.substring('RESTORE:'.length);
    const entry = (state.config?.archivedInstances ?? []).find(
      (a) => a.instance.instanceId === instanceId
    );
    try {
      await omniApi.restoreArchivedTab(instanceId);
      await closeHeaderAddModal();
      showToast(
        entry
          ? `「${getArchivedDisplayTitle(entry.instance)}」をログイン記憶から呼び出しました`
          : 'ログイン記憶からアカウントを呼び出しました'
      );
    } catch (err) {
      showToast(String(err));
    }
    return;
  }

  if (target === HEADER_ADD_NEW_TARGET && opt) {
    await closeHeaderAddModal();
    await createNewAccountForHeaderOption(opt);
  }
}

const ICON_VOLUME_ON =
  '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><path d="M15.54 8.46a5 5 0 0 1 0 7.07"/><path d="M19.07 4.93a10 10 0 0 1 0 14.14"/></svg>';
const ICON_VOLUME_OFF =
  '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><line x1="23" y1="9" x2="17" y2="15"/><line x1="17" y1="9" x2="23" y2="15"/></svg>';

function getInstanceDisplayTitle(inst: ServiceInstance): string {
  const key = getServiceGroupKey(inst);
  const group = getServiceGroups().find((g) => g.key === key);
  if (!group) return inst.name;
  const idx = Math.max(
    0,
    group.accounts.findIndex((a) => a.instanceId === inst.instanceId)
  );
  const label = getAccountDisplayLabel(inst, idx, group.displayName);
  return `${group.displayName} · ${label}`;
}

function getActiveDisplayTitle(): string {
  const active = getActiveInstance();
  if (!active) return 'サービス未選択';
  return getInstanceDisplayTitle(active);
}

interface CounterTargetInfo {
  target: ServiceInstance | undefined;
  isCrossSite: boolean;
  effectiveService: string | null;
}

/**
 * Threads タブ内で Instagram を開いている場合など、現在表示中URLのSNSに合わせて
 * フォロー・アンフォローカウンターの表示／操作対象インスタンスを解決する。
 */
function getCounterTargetInfo(): CounterTargetInfo {
  const active = getActiveInstance();
  if (!active || !state.config) {
    return { target: undefined, isCrossSite: false, effectiveService: null };
  }
  const rt = state.runtimeMap.get(active.instanceId);
  const detectedService = detectPlatformServiceFromUrl(rt?.currentUrl);
  if (!detectedService || detectedService === active.serviceId) {
    return { target: active, isCrossSite: false, effectiveService: active.serviceId };
  }

  const candidates = state.config.instances.filter((i) => i.serviceId === detectedService);
  if (candidates.length === 0) {
    return { target: undefined, isCrossSite: true, effectiveService: detectedService };
  }

  // 1. 判明しているハンドル（クロスサイト検出ハンドルを優先、無ければ元インスタンスのハンドル）
  const crossSiteHandle =
    rt?.crossSiteService === detectedService && rt?.crossSiteHandle
      ? rt.crossSiteHandle
      : null;
  const knownHandle = crossSiteHandle || active.detectedHandle || null;
  let fallbackPool = candidates;
  if (knownHandle) {
    const byHandle = candidates.find((c) => c.detectedHandle === knownHandle);
    if (byHandle) {
      return { target: byHandle, isCrossSite: true, effectiveService: detectedService };
    }
    // すでに別アカウントのハンドルが紐づいている候補へ誤帰属しないよう未設定候補のみに限定
    fallbackPool = candidates.filter((c) => !c.detectedHandle);
    if (fallbackPool.length === 0) {
      return { target: undefined, isCrossSite: true, effectiveService: detectedService };
    }
  }
  // 2. 対象サービスで直近アクティブだったアカウント
  const remembered = state.lastActiveByGroup.get(detectedService);
  if (remembered) {
    const byLast = fallbackPool.find((c) => c.instanceId === remembered);
    if (byLast) {
      return { target: byLast, isCrossSite: true, effectiveService: detectedService };
    }
  }
  // 3. 同一アカウントラベル
  const activeLbl = active.accountLabel?.trim();
  if (activeLbl) {
    const byLbl = fallbackPool.find((c) => c.accountLabel?.trim() === activeLbl);
    if (byLbl) {
      return { target: byLbl, isCrossSite: true, effectiveService: detectedService };
    }
  }
  return { target: fallbackPool[0], isCrossSite: true, effectiveService: detectedService };
}

function hasExpiredFollowCounter(inst: ServiceInstance, nowSecs: number): boolean {
  if ((inst.followCountToday ?? 0) > 0) {
    if (
      (typeof inst.followNextResetAt === 'number' &&
        inst.followNextResetAt > 0 &&
        nowSecs >= inst.followNextResetAt) ||
      (typeof inst.followFullResetAt === 'number' &&
        inst.followFullResetAt > 0 &&
        nowSecs >= inst.followFullResetAt)
    ) {
      return true;
    }
  }
  if ((inst.unfollowCountToday ?? 0) > 0) {
    if (
      (typeof inst.unfollowNextResetAt === 'number' &&
        inst.unfollowNextResetAt > 0 &&
        nowSecs >= inst.unfollowNextResetAt) ||
      (typeof inst.unfollowFullResetAt === 'number' &&
        inst.unfollowFullResetAt > 0 &&
        nowSecs >= inst.unfollowFullResetAt)
    ) {
      return true;
    }
  }
  return false;
}

function refreshFollowCountsSilently(): void {
  if (followModalRefreshing) return;
  followModalRefreshing = true;
  void omniApi
    .refreshFollowCounts()
    .then((cfg) => {
      state.config = cfg;
      renderToolbarAndViewport();
      if (!el('follow-modal').classList.contains('hidden')) {
        renderFollowModal();
      }
    })
    .catch(() => {})
    .finally(() => {
      followModalRefreshing = false;
    });
}

function updateFollowCounterTooltip(triggerRefreshIfExpired = false): void {
  const followBtn = el<HTMLButtonElement>('btn-follow-counter');
  const collapsedFollowBtn = el<HTMLButtonElement>('btn-collapsed-follow');
  const counterInfo = getCounterTargetInfo();
  const counterInst = counterInfo.target;
  if (counterInst) {
    const todayFollow = counterInst.followCountToday ?? 0;
    const todayUnfollow = counterInst.unfollowCountToday ?? 0;
    const liveParts: string[] = [];
    if (counterInfo.isCrossSite) {
      liveParts.push(`${getInstanceDisplayTitle(counterInst)} を表示中`);
    }
    if (counterInst.detectedHandle) liveParts.push(`@${counterInst.detectedHandle}`);
    if (typeof counterInst.snsFollowingCount === 'number') {
      liveParts.push(`SNS実フォロー中 ${counterInst.snsFollowingCount.toLocaleString()}人`);
    }
    if (typeof counterInst.snsFollowersCount === 'number') {
      liveParts.push(`フォロワー ${counterInst.snsFollowersCount.toLocaleString()}人`);
    }
    const winH = Math.max(1, Math.min(168, state.config?.settings.followWindowHours ?? 24));
    const baseTip = `直近${winH}時間 · フォロー ${todayFollow} / アンフォロー ${todayUnfollow}`;
    const nowSecs = Math.floor(Date.now() / 1000);
    const resetTips: string[] = [];
    if (todayFollow > 0 && typeof counterInst.followFullResetAt === 'number' && counterInst.followFullResetAt > 0) {
      const nextR =
        typeof counterInst.followNextResetAt === 'number' && counterInst.followNextResetAt > 0
          ? counterInst.followNextResetAt
          : counterInst.followFullResetAt;
      const fullR = counterInst.followFullResetAt;
      if (todayFollow > 1 && fullR - nextR >= 60) {
        resetTips.push(
          `フォロー回復: 次回 ${formatResetRemaining(nextR - nowSecs)} / 全リセット ${formatResetRemaining(fullR - nowSecs)}`
        );
      } else {
        resetTips.push(`フォローリセットまで: ${formatResetRemaining(fullR - nowSecs)}`);
      }
    }
    if (
      todayUnfollow > 0 &&
      typeof counterInst.unfollowFullResetAt === 'number' &&
      counterInst.unfollowFullResetAt > 0
    ) {
      const nextR =
        typeof counterInst.unfollowNextResetAt === 'number' && counterInst.unfollowNextResetAt > 0
          ? counterInst.unfollowNextResetAt
          : counterInst.unfollowFullResetAt;
      const fullR = counterInst.unfollowFullResetAt;
      if (todayUnfollow > 1 && fullR - nextR >= 60) {
        resetTips.push(
          `解除回復: 次回 ${formatResetRemaining(nextR - nowSecs)} / 全リセット ${formatResetRemaining(fullR - nowSecs)}`
        );
      } else {
        resetTips.push(`解除リセットまで: ${formatResetRemaining(fullR - nowSecs)}`);
      }
    }
    const tipLines = [baseTip];
    if (resetTips.length > 0) tipLines.push(...resetTips);
    if (liveParts.length > 0) tipLines.push(liveParts.join(' · '));
    const followTip = tipLines.join('\n');
    followBtn.title = followTip;
    collapsedFollowBtn.title = followTip;
    if (triggerRefreshIfExpired && hasExpiredFollowCounter(counterInst, nowSecs)) {
      refreshFollowCountsSilently();
    }
  } else if (counterInfo.isCrossSite && counterInfo.effectiveService) {
    const svcName =
      getCatalogService(counterInfo.effectiveService)?.name ?? counterInfo.effectiveService;
    const tip = `${svcName} を表示中（サービス一覧に ${svcName} を追加するとカウントできます）`;
    followBtn.title = tip;
    collapsedFollowBtn.title = tip;
  } else {
    followBtn.title = '';
    collapsedFollowBtn.title = '';
  }
}

function updateFollowCounterControls(): void {
  const followBtn = el<HTMLButtonElement>('btn-follow-counter');
  const followLabelEl = el<HTMLElement>('follow-pill-label');
  const followTodayEl = el<HTMLElement>('follow-today-count');
  const unfollowSepEl = el<HTMLElement>('unfollow-pill-sep');
  const unfollowTodayEl = el<HTMLElement>('unfollow-today-count');
  const collapsedFollowBtn = el<HTMLButtonElement>('btn-collapsed-follow');
  const collapsedFollowEl = el<HTMLSpanElement>('collapsed-follow-count');

  const counterInfo = getCounterTargetInfo();
  const counterInst = counterInfo.target;
  const todayFollow = counterInst?.followCountToday ?? 0;
  const todayUnfollow = counterInst?.unfollowCountToday ?? 0;
  followBtn.disabled = !counterInst;
  collapsedFollowBtn.disabled = !counterInst;
  const crossBadge = counterInfo.isCrossSite && counterInst ? counterInst.badge : '';
  followLabelEl.textContent = crossBadge;
  followLabelEl.classList.toggle('hidden', !crossBadge);
  followTodayEl.textContent = String(todayFollow);
  unfollowTodayEl.textContent = `-${todayUnfollow}`;
  const showUnfollowPill = todayUnfollow > 0;
  unfollowSepEl.classList.toggle('hidden', !showUnfollowPill);
  unfollowTodayEl.classList.toggle('hidden', !showUnfollowPill);
  const crossPrefix = crossBadge ? `${crossBadge} ` : '';
  collapsedFollowEl.textContent = showUnfollowPill
    ? `${crossPrefix}${todayFollow}/-${todayUnfollow}`
    : `${crossPrefix}${todayFollow}`;
  followBtn.classList.toggle('has-count', todayFollow > 0 || todayUnfollow > 0);
  collapsedFollowBtn.classList.toggle('has-count', todayFollow > 0 || todayUnfollow > 0);
  updateFollowCounterTooltip(false);
  if (!el('follow-modal').classList.contains('hidden')) {
    renderFollowModal();
  }
}

function renderToolbarAndViewport(): void {
  const active = getActiveInstance();
  const rt = active ? state.runtimeMap.get(active.instanceId) : undefined;

  const backBtn = el<HTMLButtonElement>('btn-back');
  const fwdBtn = el<HTMLButtonElement>('btn-forward');
  const copyUrlBtn = el<HTMLButtonElement>('btn-copy-url');
  const uaBtn = el<HTMLButtonElement>('btn-toggle-ua');
  const muteBtn = el<HTMLButtonElement>('btn-toggle-mute');
  const zoomResetBtn = el<HTMLButtonElement>('btn-zoom-reset');

  const followBtn = el<HTMLButtonElement>('btn-follow-counter');
  const followLabelEl = el<HTMLElement>('follow-pill-label');
  const followTodayEl = el<HTMLElement>('follow-today-count');
  const unfollowSepEl = el<HTMLElement>('unfollow-pill-sep');
  const unfollowTodayEl = el<HTMLElement>('unfollow-today-count');
  const collapsedNewTabBtn = el<HTMLButtonElement>('btn-collapsed-new-subtab');
  const collapsedFollowBtn = el<HTMLButtonElement>('btn-collapsed-follow');
  const collapsedFollowEl = el<HTMLSpanElement>('collapsed-follow-count');
  const collapsedReloadBtn = el<HTMLButtonElement>('btn-collapsed-reload');
  const gmailBtn = el<HTMLButtonElement>('btn-open-gmail');
  const gmailLabelEl = el<HTMLSpanElement>('open-gmail-label');
  const collapsedGmailBtn = el<HTMLButtonElement>('btn-collapsed-gmail');
  const collapsedGmailLabelEl = el<HTMLSpanElement>('collapsed-gmail-label');

  gmailBtn.classList.toggle('active', state.gmailOpen);
  collapsedGmailBtn.classList.toggle('active', state.gmailOpen);
  gmailLabelEl.textContent = state.gmailOpen ? 'Gmail ✕' : 'Gmail';
  collapsedGmailLabelEl.textContent = state.gmailOpen ? 'Gmail ✕' : 'Gmail';
  const gmailTip = state.gmailOpen
    ? 'Gmailを閉じて元のSNSへ戻る'
    : 'アプリ内で Gmail を開く（SNS認証メール確認用）';
  gmailBtn.title = gmailTip;
  collapsedGmailBtn.title = gmailTip;

  const emptyEl = el<HTMLDivElement>('empty-state');
  const sleepingEl = el<HTMLDivElement>('sleeping-state');
  const errorEl = el<HTMLDivElement>('error-state');

  emptyEl.classList.add('hidden');
  sleepingEl.classList.add('hidden');
  errorEl.classList.add('hidden');

  if (state.gmailOpen) {
    const grt = state.gmailRuntime;
    backBtn.disabled = !grt?.canGoBack;
    fwdBtn.disabled = !grt?.canGoForward;
    collapsedReloadBtn.disabled = false;
    copyUrlBtn.disabled = false;
    if (grt?.loadError) {
      el<HTMLParagraphElement>('error-detail').textContent = grt.loadError;
      errorEl.classList.remove('hidden');
    }
    if (!active) {
      followBtn.disabled = true;
      collapsedNewTabBtn.disabled = true;
      collapsedFollowBtn.disabled = true;
      followLabelEl.textContent = '';
      followLabelEl.classList.add('hidden');
      followTodayEl.textContent = '0';
      unfollowTodayEl.textContent = '-0';
      unfollowSepEl.classList.add('hidden');
      unfollowTodayEl.classList.add('hidden');
      collapsedFollowEl.textContent = '0';
      followBtn.classList.remove('has-count');
      collapsedFollowBtn.classList.remove('has-count');
      followBtn.title = '';
      collapsedFollowBtn.title = '';
      uaBtn.textContent = 'PC版';
      uaBtn.classList.remove('mobile-mode');
      muteBtn.innerHTML = ICON_VOLUME_ON;
      zoomResetBtn.textContent = '100%';
    } else {
      collapsedNewTabBtn.disabled = false;
      updateFollowCounterControls();
    }
    return;
  }

  if (!active) {
    backBtn.disabled = true;
    fwdBtn.disabled = true;
    followBtn.disabled = true;
    collapsedNewTabBtn.disabled = true;
    collapsedFollowBtn.disabled = true;
    collapsedReloadBtn.disabled = true;
    copyUrlBtn.disabled = true;
    followLabelEl.textContent = '';
    followLabelEl.classList.add('hidden');
    followTodayEl.textContent = '0';
    unfollowTodayEl.textContent = '-0';
    unfollowSepEl.classList.add('hidden');
    unfollowTodayEl.classList.add('hidden');
    collapsedFollowEl.textContent = '0';
    followBtn.classList.remove('has-count');
    collapsedFollowBtn.classList.remove('has-count');
    followBtn.title = '';
    collapsedFollowBtn.title = '';
    uaBtn.textContent = 'PC版';
    uaBtn.classList.remove('mobile-mode');
    muteBtn.innerHTML = ICON_VOLUME_ON;
    zoomResetBtn.textContent = '100%';
    emptyEl.classList.remove('hidden');
    return;
  }

  const displayTitle = getActiveDisplayTitle();
  collapsedNewTabBtn.disabled = false;
  collapsedReloadBtn.disabled = false;
  copyUrlBtn.disabled = false;
  updateFollowCounterControls();
  backBtn.disabled = !rt?.canGoBack;
  fwdBtn.disabled = !rt?.canGoForward;

  const isMobile = active.uaMode === 'mobile';
  uaBtn.textContent = isMobile ? 'スマホ版' : 'PC版';
  uaBtn.classList.toggle('mobile-mode', isMobile);

  muteBtn.innerHTML = active.muted ? ICON_VOLUME_OFF : ICON_VOLUME_ON;
  zoomResetBtn.textContent = `${Math.round(active.zoomFactor * 100)}%`;

  if (rt?.isSleeping) {
    el<HTMLHeadingElement>('sleeping-title').textContent = `「${displayTitle}」は休止中です`;
    sleepingEl.classList.remove('hidden');
  } else if (rt?.loadError) {
    el<HTMLParagraphElement>('error-detail').textContent = rt.loadError;
    errorEl.classList.remove('hidden');
  }
}

function renderArchivedLoginsPanel(): void {
  const listEl = el<HTMLDivElement>('archived-logins-list');
  const purgeAllBtn = el<HTMLButtonElement>('btn-purge-all-archived');
  const allArchived = state.config?.archivedInstances ?? [];

  purgeAllBtn.classList.toggle('hidden', allArchived.length === 0);

  const q = state.catalogSearchQuery.trim().toLowerCase();
  const filtered = allArchived.filter((entry) => {
    if (!q) return true;
    const inst = entry.instance;
    return (
      inst.name.toLowerCase().includes(q) ||
      (inst.accountLabel ?? '').toLowerCase().includes(q) ||
      (inst.detectedHandle ?? '').toLowerCase().includes(q) ||
      inst.serviceId.toLowerCase().includes(q) ||
      inst.url.toLowerCase().includes(q)
    );
  });

  listEl.innerHTML = '';
  if (filtered.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'archived-empty';
    empty.textContent =
      allArchived.length === 0
        ? '保存済みのログイン記憶はまだありません。\nサイドバーやヘッダーからタブ／アカウントを削除すると、ログイン状態が自動的にここへ保存されます。'
        : '検索条件に一致するログイン記憶が見つかりません。';
    listEl.appendChild(empty);
    return;
  }

  for (const entry of filtered) {
    const inst = entry.instance;
    const card = document.createElement('div');
    card.className = 'archived-card';

    const avatar = document.createElement('div');
    avatar.className = 'catalog-card-avatar';
    avatar.style.background = inst.color;
    avatar.textContent = inst.badge;

    const meta = document.createElement('div');
    meta.className = 'archived-card-meta';

    const title = document.createElement('div');
    title.className = 'archived-card-title';
    title.textContent = getArchivedDisplayTitle(inst);
    title.title = `${getArchivedDisplayTitle(inst)}\n${inst.url}`;

    const sub = document.createElement('div');
    sub.className = 'archived-card-sub';
    const timeStr = formatArchivedTimestamp(entry.archivedAt);
    sub.textContent = timeStr ? `保存: ${timeStr} · ${inst.url}` : inst.url;

    meta.appendChild(title);
    meta.appendChild(sub);

    const actions = document.createElement('div');
    actions.className = 'archived-card-actions';

    const renameBtn = document.createElement('button');
    renameBtn.type = 'button';
    renameBtn.className = 'btn-secondary btn-xs';
    renameBtn.textContent = '✎ 名前';
    renameBtn.title = 'このログイン記憶のアカウント名を変更';
    renameBtn.addEventListener('click', () => {
      attachArchivedInlineRename(entry.instance, title, (updated) => {
        entry.instance = updated;
      });
    });

    const restoreBtn = document.createElement('button');
    restoreBtn.type = 'button';
    restoreBtn.className = 'btn-primary btn-xs';
    restoreBtn.textContent = '呼び出す';
    restoreBtn.title = 'ログイン記憶を保ったまま一覧へ復元して開く';
    restoreBtn.addEventListener('click', async () => {
      try {
        await omniApi.restoreArchivedTab(inst.instanceId);
        await closeCatalogModal();
        showToast(`「${getArchivedDisplayTitle(entry.instance)}」を呼び出しました`);
      } catch (err) {
        showToast(String(err));
      }
    });

    const purgeBtn = document.createElement('button');
    purgeBtn.type = 'button';
    purgeBtn.className = 'btn-secondary btn-xs danger-text';
    purgeBtn.textContent = '完全削除';
    purgeBtn.title = 'このログイン記憶（Cookie・プロファイル）を完全に消去';
    purgeBtn.addEventListener('click', async (e) => {
      const ok = await openConfirmDialog({
        title: 'ログイン記憶を完全削除',
        message: `「${getArchivedDisplayTitle(entry.instance)}」のログイン記憶（Cookie・セッション）を完全に消去しますか？\n※ この操作は取り消せません。`,
        confirmLabel: '完全削除する',
        danger: true,
        anchorEl: purgeBtn,
        anchorPoint: { x: e.clientX, y: e.clientY }
      });
      if (!ok) return;
      await omniApi.purgeArchivedTab(inst.instanceId);
      showToast(`「${getArchivedDisplayTitle(entry.instance)}」のログイン記憶を完全削除しました`);
    });

    actions.appendChild(renameBtn);
    actions.appendChild(restoreBtn);
    actions.appendChild(purgeBtn);
    card.appendChild(avatar);
    card.appendChild(meta);
    card.appendChild(actions);
    listEl.appendChild(card);
  }
}

function renderCatalog(): void {
  const catTabs = el<HTMLDivElement>('catalog-categories');
  const grid = el<HTMLDivElement>('catalog-grid');
  const archivedPanel = el<HTMLDivElement>('archived-logins-panel');
  const customForm = el<HTMLFormElement>('custom-service-form');
  const archivedList = state.config?.archivedInstances ?? [];

  // Category tabs
  catTabs.innerHTML = '';
  const allTab = document.createElement('button');
  allTab.type = 'button';
  allTab.className = `cat-tab ${state.selectedCatalogCategory === 'all' ? 'active' : ''}`;
  allTab.textContent = `すべて (${state.catalog.length})`;
  allTab.addEventListener('click', () => {
    state.selectedCatalogCategory = 'all';
    renderCatalog();
  });
  catTabs.appendChild(allTab);

  // 保存済みログイン記憶タブ
  const archivedTab = document.createElement('button');
  archivedTab.type = 'button';
  archivedTab.className = `cat-tab archived-tab${archivedList.length > 0 ? ' has-items' : ''}${
    state.selectedCatalogCategory === 'archived' ? ' active' : ''
  }`;
  archivedTab.textContent = `ログイン記憶 (${archivedList.length})`;
  archivedTab.title = '削除したタブのログイン記憶を呼び出す・管理する';
  archivedTab.addEventListener('click', () => {
    state.selectedCatalogCategory = 'archived';
    renderCatalog();
  });
  catTabs.appendChild(archivedTab);

  for (const cat of state.categories) {
    const count =
      cat.id === 'custom'
        ? null
        : state.catalog.filter((s) => s.category === cat.id).length;

    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'cat-tab';
    if (state.selectedCatalogCategory === cat.id) btn.classList.add('active');
    btn.textContent = count !== null ? `${cat.label} (${count})` : cat.label;
    btn.addEventListener('click', () => {
      state.selectedCatalogCategory = cat.id;
      renderCatalog();
    });
    catTabs.appendChild(btn);
  }

  const reorderHint = el<HTMLSpanElement>('catalog-reorder-hint');
  const resetOrderBtn = el<HTMLButtonElement>('btn-catalog-reset-order');
  const customCatalogOrder = state.config?.settings.catalogOrder ?? [];

  if (state.selectedCatalogCategory === 'archived') {
    grid.classList.add('hidden');
    customForm.classList.add('hidden');
    archivedPanel.classList.remove('hidden');
    reorderHint.classList.add('hidden');
    resetOrderBtn.classList.add('hidden');
    renderArchivedLoginsPanel();
    return;
  }

  if (state.selectedCatalogCategory === 'custom') {
    grid.classList.add('hidden');
    archivedPanel.classList.add('hidden');
    customForm.classList.remove('hidden');
    reorderHint.classList.add('hidden');
    resetOrderBtn.classList.add('hidden');
    return;
  }

  grid.classList.remove('hidden');
  archivedPanel.classList.add('hidden');
  customForm.classList.add('hidden');

  const q = state.catalogSearchQuery.trim().toLowerCase();
  const orderedCatalog = sortCatalogServices(state.catalog, customCatalogOrder);
  const canReorder = !q;
  reorderHint.classList.toggle('hidden', !canReorder);
  resetOrderBtn.classList.toggle('hidden', customCatalogOrder.length === 0);

  const filtered = orderedCatalog.filter((svc) => {
    if (state.selectedCatalogCategory !== 'all' && svc.category !== state.selectedCatalogCategory) {
      return false;
    }
    if (!q) return true;
    return (
      svc.name.toLowerCase().includes(q) ||
      svc.id.toLowerCase().includes(q) ||
      svc.description.toLowerCase().includes(q) ||
      svc.aliases.some((alias) => alias.toLowerCase().includes(q))
    );
  });

  // Count how many times each service is already added / archived
  const addedCounts = new Map<string, number>();
  for (const inst of state.config?.instances ?? []) {
    addedCounts.set(inst.serviceId, (addedCounts.get(inst.serviceId) ?? 0) + 1);
  }
  const archivedByService = new Map<string, ArchivedInstance[]>();
  for (const entry of archivedList) {
    const arr = archivedByService.get(entry.instance.serviceId) ?? [];
    arr.push(entry);
    archivedByService.set(entry.instance.serviceId, arr);
  }

  grid.innerHTML = '';

  if (filtered.length === 0) {
    const noMatch = document.createElement('div');
    noMatch.style.gridColumn = '1 / -1';
    noMatch.style.textAlign = 'center';
    noMatch.style.padding = '36px 12px';
    noMatch.style.color = 'var(--text-secondary)';
    noMatch.innerHTML =
      '一致するサービスが見つかりません。「カスタム追加」タブから任意のURLを自由に追加できます。';
    grid.appendChild(noMatch);
    return;
  }

  const ICON_CUSTOMIZE_SLIDERS =
    '<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><line x1="4" y1="21" x2="4" y2="14"/><line x1="4" y1="10" x2="4" y2="3"/><line x1="12" y1="21" x2="12" y2="12"/><line x1="12" y1="8" x2="12" y2="3"/><line x1="20" y1="21" x2="20" y2="16"/><line x1="20" y1="12" x2="20" y2="3"/><line x1="1" y1="14" x2="7" y2="14"/><line x1="9" y1="8" x2="15" y2="8"/><line x1="17" y1="16" x2="23" y2="16"/></svg>';

  for (const svc of filtered) {
    const count = addedCounts.get(svc.id) ?? 0;
    const svcArchived = archivedByService.get(svc.id) ?? [];
    const card = document.createElement('div');
    card.className = canReorder ? 'catalog-card reorderable' : 'catalog-card';
    card.draggable = canReorder;
    card.dataset.serviceId = svc.id;
    card.title = svc.note
      ? `${svc.name} (${svc.url})\n${svc.description}\n※ ${svc.note}`
      : `${svc.name} (${svc.url})\n${svc.description}`;

    if (canReorder) {
      card.addEventListener('dragstart', (e) => {
        dragSourceCatalogId = svc.id;
        card.classList.add('dragging');
        e.dataTransfer?.setData('text/plain', svc.id);
      });
      card.addEventListener('dragend', () => {
        dragSourceCatalogId = null;
        card.classList.remove('dragging');
        grid.querySelectorAll('.catalog-card.drag-over').forEach((n) => n.classList.remove('drag-over'));
      });
      card.addEventListener('dragover', (e) => {
        if (!dragSourceCatalogId || dragSourceCatalogId === svc.id) return;
        e.preventDefault();
        card.classList.add('drag-over');
      });
      card.addEventListener('dragleave', () => {
        card.classList.remove('drag-over');
      });
      card.addEventListener('drop', async (e) => {
        e.preventDefault();
        card.classList.remove('drag-over');
        if (!dragSourceCatalogId || dragSourceCatalogId === svc.id) return;
        const ids = orderedCatalog.map((item) => item.id);
        const fromIdx = ids.indexOf(dragSourceCatalogId);
        const toIdx = ids.indexOf(svc.id);
        if (fromIdx === -1 || toIdx === -1) return;
        const [moved] = ids.splice(fromIdx, 1);
        ids.splice(toIdx, 0, moved);
        await omniApi.updateSettings({ catalogOrder: ids });
      });

      const handle = document.createElement('span');
      handle.className = 'catalog-drag-handle';
      handle.textContent = '⋮⋮';
      handle.title = 'ドラッグしてSNSの並び順を変更';
      card.appendChild(handle);
    }

    const avatar = document.createElement('div');
    avatar.className = 'catalog-card-avatar';
    avatar.style.background = svc.color;
    avatar.textContent = svc.badge;

    const titleWrap = document.createElement('div');
    titleWrap.className = 'catalog-card-title-wrap';

    const title = document.createElement('div');
    title.className = 'catalog-card-title';

    const nameText = document.createElement('span');
    nameText.className = 'catalog-card-name';
    nameText.textContent = svc.name;
    title.appendChild(nameText);

    if (count > 0) {
      const chip = document.createElement('span');
      chip.className = 'added-chip';
      chip.textContent = count === 1 ? '済' : `${count}垢`;
      chip.title = count === 1 ? '追加済み' : `${count}個追加済み`;
      title.appendChild(chip);
    }

    if (svcArchived.length > 0) {
      const archChip = document.createElement('button');
      archChip.type = 'button';
      archChip.className = 'archived-chip';
      archChip.textContent = svcArchived.length === 1 ? '記憶あり' : `記憶${svcArchived.length}`;
      archChip.title = `削除済みのログイン記憶が ${svcArchived.length} 件あります（クリックで呼び出し）`;
      archChip.addEventListener('click', (e) => {
        e.stopPropagation();
        state.selectedCatalogCategory = 'archived';
        state.catalogSearchQuery = svc.name;
        el<HTMLInputElement>('catalog-search').value = svc.name;
        renderCatalog();
      });
      title.appendChild(archChip);
    }

    titleWrap.appendChild(title);

    const actions = document.createElement('div');
    actions.className = 'catalog-card-actions';

    const addBtn = document.createElement('button');
    addBtn.type = 'button';
    addBtn.className = 'btn-primary catalog-add-btn';
    addBtn.textContent = count > 0 ? '＋別垢' : '＋追加';
    addBtn.title = count > 0 ? `「${svc.name}」の別アカウントを追加して開く` : `「${svc.name}」を追加して開く`;
    addBtn.addEventListener('click', async () => {
      const doCreate = async () => {
        const existingForSvc = (state.config?.instances ?? []).filter((i) => i.serviceId === svc.id);
        const existingLabels = existingForSvc.map((acc, idx) =>
          getAccountDisplayLabel(acc, idx, svc.name)
        );
        const nextLabel = nextDefaultAccountLabel(existingLabels);
        if (svc.requiresCustomUrl) {
          await openEditModalForTemplate(svc, count, nextLabel);
          return;
        }
        await addServiceAndCloseCatalog({
          serviceId: svc.id,
          name: svc.name,
          accountLabel: nextLabel,
          category: svc.category,
          url: svc.url,
          color: svc.color,
          badge: svc.badge,
          uaMode: svc.defaultUa
        });
      };
      if (svcArchived.length > 0) {
        await closeCatalogModal();
        await openArchivedPickModal(svc.name, svcArchived, doCreate);
        return;
      }
      await doCreate();
    });

    const customizeBtn = document.createElement('button');
    customizeBtn.type = 'button';
    customizeBtn.className = 'btn-secondary catalog-custom-btn';
    customizeBtn.innerHTML = ICON_CUSTOMIZE_SLIDERS;
    customizeBtn.title = '詳細設定（アカウント名やURLを変更してから追加）';
    customizeBtn.setAttribute('aria-label', `${svc.name} の詳細設定`);
    customizeBtn.addEventListener('click', () => {
      const existingForSvc = (state.config?.instances ?? []).filter((i) => i.serviceId === svc.id);
      const existingLabels = existingForSvc.map((acc, idx) =>
        getAccountDisplayLabel(acc, idx, svc.name)
      );
      const nextLabel = nextDefaultAccountLabel(existingLabels);
      void openEditModalForTemplate(svc, count, nextLabel);
    });

    actions.appendChild(addBtn);
    actions.appendChild(customizeBtn);
    card.appendChild(avatar);
    card.appendChild(titleWrap);
    card.appendChild(actions);
    grid.appendChild(card);
  }
}

let isAddingService = false;

async function addServiceAndCloseCatalog(payload: AddInstancePayload): Promise<void> {
  if (isAddingService) return;
  isAddingService = true;
  try {
    await omniApi.addTab(payload);
    el('catalog-modal').classList.add('hidden');
    el('edit-modal').classList.add('hidden');
    await syncOverlayToMain();
    const labelSuffix = payload.accountLabel ? ` / ${payload.accountLabel}` : '';
    showToast(`「${payload.name}${labelSuffix}」を追加しました`);
  } finally {
    isAddingService = false;
  }
}

async function openCatalogModal(
  initialCategory?: ServiceCategory | 'all' | 'archived'
): Promise<void> {
  if (initialCategory) {
    state.selectedCatalogCategory = initialCategory;
    if (initialCategory === 'archived') {
      state.catalogSearchQuery = '';
      el<HTMLInputElement>('catalog-search').value = '';
    }
  }
  el('catalog-modal').classList.remove('hidden');
  await syncOverlayToMain();
  renderCatalog();
  const searchInput = el<HTMLInputElement>('catalog-search');
  searchInput.focus();
  searchInput.select();
}

async function closeCatalogModal(): Promise<void> {
  el('catalog-modal').classList.add('hidden');
  await syncOverlayToMain();
}

async function openEditModalForTemplate(
  svc: CatalogService,
  existingCount: number,
  suggestedAccountLabel?: string
): Promise<void> {
  state.editingMode = 'create';
  state.editingInstanceId = null;
  state.editingTemplate = svc;

  el<HTMLHeadingElement>('edit-modal-title').textContent = `${svc.name} を詳細追加`;
  el<HTMLInputElement>('edit-account-label').value =
    suggestedAccountLabel ?? (existingCount > 0 ? `アカウント ${existingCount + 1}` : 'メイン');
  el<HTMLInputElement>('edit-name').value = svc.name;
  el<HTMLInputElement>('edit-url').value = svc.url;
  el<HTMLSelectElement>('edit-ua').value = svc.defaultUa;
  el<HTMLInputElement>('edit-color').value = svc.color;
  el<HTMLInputElement>('edit-notifications').checked = true;

  el('edit-modal').classList.remove('hidden');
  await syncOverlayToMain();
  const accInput = el<HTMLInputElement>('edit-account-label');
  accInput.focus();
  accInput.select();
}

async function openEditModalForExisting(
  inst: ServiceInstance,
  focusAccountLabel = true
): Promise<void> {
  state.editingMode = 'edit';
  state.editingInstanceId = inst.instanceId;
  state.editingTemplate = null;

  const group = getServiceGroups().find((g) => g.key === getServiceGroupKey(inst));
  const siblingIdx = group
    ? Math.max(
        0,
        group.accounts.findIndex((a) => a.instanceId === inst.instanceId)
      )
    : 0;
  const currentLabel = getAccountDisplayLabel(inst, siblingIdx, group?.displayName);

  el<HTMLHeadingElement>('edit-modal-title').textContent = `「${group?.displayName ?? inst.name} · ${currentLabel}」の設定`;
  el<HTMLInputElement>('edit-account-label').value = currentLabel;
  el<HTMLInputElement>('edit-name').value = inst.name;
  el<HTMLInputElement>('edit-url').value = inst.url;
  el<HTMLSelectElement>('edit-ua').value = inst.uaMode;
  el<HTMLInputElement>('edit-color').value = inst.color;
  el<HTMLInputElement>('edit-notifications').checked = inst.notificationsEnabled;

  el('edit-modal').classList.remove('hidden');
  await syncOverlayToMain();
  const focusEl = el<HTMLInputElement>(focusAccountLabel ? 'edit-account-label' : 'edit-name');
  focusEl.focus();
  focusEl.select();
}

async function closeEditModal(): Promise<void> {
  el('edit-modal').classList.add('hidden');
  state.editingMode = null;
  state.editingInstanceId = null;
  state.editingTemplate = null;
  await syncOverlayToMain();
}

async function refreshFollowHistorySummaryUi(instanceId?: string): Promise<void> {
  try {
    const summary = await omniApi.getFollowHistorySummary(instanceId);
    const total = summary.totalUniqueTargets ?? 0;
    const cur = summary.currentAccountTargets ?? 0;
    const settingsText =
      total > 0
        ? `記録: ${total.toLocaleString()} 人（全アカウント延べ ${summary.totalRecords.toLocaleString()} 件）`
        : '記録なし（フォロー／リクエストすると自動記録されます）';
    const settingsEl = document.getElementById('setting-follow-history-summary');
    if (settingsEl) settingsEl.textContent = settingsText;
    const settingsClearBtn = document.getElementById('btn-clear-follow-history-all') as HTMLButtonElement | null;
    if (settingsClearBtn) settingsClearBtn.disabled = summary.totalRecords <= 0;

    const modalEl = document.getElementById('follow-history-summary-text');
    if (modalEl) {
      if (total <= 0) {
        modalEl.textContent = '記録なし（鍵垢への申請やフォローで自動記録）';
      } else if (instanceId) {
        modalEl.textContent = `このアカウント: ${cur.toLocaleString()} 人 · 全アカウント合計: ${total.toLocaleString()} 人`;
      } else {
        modalEl.textContent = `全アカウント合計: ${total.toLocaleString()} 人`;
      }
    }
    const clearCurBtn = document.getElementById('btn-follow-history-clear-current') as HTMLButtonElement | null;
    if (clearCurBtn) clearCurBtn.disabled = !instanceId || cur <= 0;
    const clearAllBtn = document.getElementById('btn-follow-history-clear-all') as HTMLButtonElement | null;
    if (clearAllBtn) clearAllBtn.disabled = summary.totalRecords <= 0;
  } catch {
    // ignore
  }
}

async function openSettingsModal(): Promise<void> {
  if (!state.config) return;
  const s = state.config.settings;
  el<HTMLSelectElement>('setting-theme').value = s.theme;
  el<HTMLInputElement>('setting-minimize-tray').checked = s.minimizeToTray;
  el<HTMLInputElement>('setting-sidebar-width').value = String(s.sidebarWidth);
  el<HTMLSpanElement>('setting-sidebar-width-val').textContent = String(s.sidebarWidth);
  const bottomInset = Math.max(0, Math.min(160, s.viewportBottomInset ?? 44));
  el<HTMLInputElement>('setting-bottom-inset').value = String(bottomInset);
  el<HTMLSpanElement>('setting-bottom-inset-val').textContent = String(bottomInset);
  el<HTMLInputElement>('setting-share-follow-history').checked =
    s.shareFollowHistoryAcrossAccounts !== false;

  el('settings-modal').classList.remove('hidden');
  void refreshFollowHistorySummaryUi(getCounterTargetInfo().target?.instanceId);
  await syncOverlayToMain();
}

function formatSyncTime(unixSecs?: number): string {
  if (!unixSecs) return '';
  const d = new Date(unixSecs * 1000);
  const hh = String(d.getHours()).padStart(2, '0');
  const mm = String(d.getMinutes()).padStart(2, '0');
  return `${hh}:${mm}`;
}

const followModalDraft = {
  targetInstanceId: null as string | null,
  lastHydratedHandle: '',
  lastHydratedToken: '',
  lastHydratedGist: '',
  handleDirty: false,
  tokenDirty: false,
  gistDirty: false
};

function renderResetCountdownBox(
  box: HTMLElement,
  count: number,
  nextResetAt: number | undefined,
  fullResetAt: number | undefined,
  nowDate: Date
): boolean {
  box.innerHTML = '';
  if (count <= 0 || typeof fullResetAt !== 'number' || fullResetAt <= 0) {
    box.classList.add('is-idle');
    box.textContent = 'リセット待ちなし';
    box.title = '';
    return false;
  }

  const nowSecs = Math.floor(nowDate.getTime() / 1000);
  const effNext = typeof nextResetAt === 'number' && nextResetAt > 0 ? nextResetAt : fullResetAt;
  const nextRem = effNext - nowSecs;
  const fullRem = fullResetAt - nowSecs;
  box.classList.remove('is-idle');

  if (count > 1 && fullResetAt - effNext >= 60) {
    const line1 = document.createElement('div');
    line1.className = 'follow-reset-line';
    const lbl1 = document.createElement('span');
    lbl1.textContent = '1件減少まで';
    const val1 = document.createElement('strong');
    val1.textContent = formatResetRemaining(nextRem);
    line1.appendChild(lbl1);
    line1.appendChild(val1);

    const line2 = document.createElement('div');
    line2.className = 'follow-reset-line follow-reset-sub';
    const lbl2 = document.createElement('span');
    lbl2.textContent = `全リセット ${formatResetRemaining(fullRem)}（${formatResetClock(fullResetAt, nowDate)}）`;
    line2.appendChild(lbl2);

    box.appendChild(line1);
    box.appendChild(line2);
    box.title = `次の1件減少: ${formatResetClock(effNext, nowDate)}\n完全リセット: ${formatResetClock(fullResetAt, nowDate)}`;
  } else {
    const line1 = document.createElement('div');
    line1.className = 'follow-reset-line';
    const lbl1 = document.createElement('span');
    lbl1.textContent = 'リセットまで';
    const val1 = document.createElement('strong');
    val1.textContent = formatResetRemaining(fullRem);
    line1.appendChild(lbl1);
    line1.appendChild(val1);

    const line2 = document.createElement('div');
    line2.className = 'follow-reset-line follow-reset-sub';
    line2.textContent = `予定 ${formatResetClock(fullResetAt, nowDate)}`;

    box.appendChild(line1);
    box.appendChild(line2);
    box.title = `リセット予定時刻: ${formatResetClock(fullResetAt, nowDate)}`;
  }

  return nextRem <= 0 || fullRem <= 0;
}

function updateFollowModalCountdowns(): boolean {
  const active = getCounterTargetInfo().target;
  if (!active) return false;
  const nowDate = new Date();
  const expiredF = renderResetCountdownBox(
    el<HTMLElement>('follow-reset-remaining'),
    active.followCountToday ?? 0,
    active.followNextResetAt,
    active.followFullResetAt,
    nowDate
  );
  const expiredU = renderResetCountdownBox(
    el<HTMLElement>('unfollow-reset-remaining'),
    active.unfollowCountToday ?? 0,
    active.unfollowNextResetAt,
    active.unfollowFullResetAt,
    nowDate
  );
  return expiredF || expiredU;
}

function renderFollowModal(): void {
  const counterInfo = getCounterTargetInfo();
  const active = counterInfo.target;
  if (!active || !state.config) return;
  const winH = Math.max(1, Math.min(168, state.config.settings.followWindowHours ?? 24));
  const todayCount = active.followCountToday ?? 0;
  const unfollowTodayCount = active.unfollowCountToday ?? 0;

  const baseTitle = getInstanceDisplayTitle(active);
  const withHandle = active.detectedHandle && !baseTitle.includes(`@${active.detectedHandle}`)
    ? `${baseTitle} (@${active.detectedHandle})`
    : baseTitle;
  const accountSubtitle = counterInfo.isCrossSite
    ? `${withHandle}（${getActiveDisplayTitle()}タブ内で表示中）`
    : withHandle;
  el<HTMLParagraphElement>('follow-modal-account').textContent = accountSubtitle;

  el<HTMLElement>('follow-window-label').textContent = `直近${winH}時間のフォロー数`;
  el<HTMLElement>('unfollow-window-label').textContent = `直近${winH}時間のアンフォロー数`;
  el<HTMLElement>('follow-summary-title').textContent = `全アカウントの合計（直近${winH}時間）`;
  document.querySelectorAll<HTMLButtonElement>('[data-follow-window-hours]').forEach((btn) => {
    const h = Number(btn.dataset.followWindowHours);
    btn.classList.toggle('active', h === winH);
  });
  const winInput = el<HTMLInputElement>('follow-window-hours-input');
  if (document.activeElement !== winInput) {
    winInput.value = String(winH);
  }

  el<HTMLElement>('follow-modal-today').textContent = String(todayCount);
  el<HTMLButtonElement>('btn-follow-dec').disabled = todayCount <= 0;
  el<HTMLButtonElement>('btn-follow-reset-today').disabled = todayCount <= 0;

  el<HTMLElement>('unfollow-modal-today').textContent = String(unfollowTodayCount);
  el<HTMLButtonElement>('btn-unfollow-dec').disabled = unfollowTodayCount <= 0;
  el<HTMLButtonElement>('btn-unfollow-reset-today').disabled = unfollowTodayCount <= 0;

  updateFollowModalCountdowns();

  // SNS サーバー側の実フォロー中／フォロワー数
  const snsLiveBar = el<HTMLDivElement>('follow-sns-live-bar');
  const snsLiveText = el<HTMLSpanElement>('follow-sns-live-text');
  const hasFlwng = typeof active.snsFollowingCount === 'number';
  const hasFlwrs = typeof active.snsFollowersCount === 'number';
  if (hasFlwng || hasFlwrs) {
    const parts: string[] = [];
    if (hasFlwng) parts.push(`フォロー中 ${active.snsFollowingCount!.toLocaleString()} 人`);
    if (hasFlwrs) parts.push(`フォロワー ${active.snsFollowersCount!.toLocaleString()} 人`);
    snsLiveText.textContent = parts.join(' · ');
    snsLiveBar.classList.remove('hidden');
  } else {
    snsLiveBar.classList.add('hidden');
  }

  // 同期用ハンドル入力（ユーザー編集中や未保存入力は背景更新で上書きしない）
  const handleInput = el<HTMLInputElement>('follow-handle-input');
  const persistedHandle = active.detectedHandle ?? '';
  const switchedTarget = followModalDraft.targetInstanceId !== active.instanceId;
  if (
    switchedTarget ||
    (!followModalDraft.handleDirty &&
      document.activeElement !== handleInput &&
      (handleInput.value !== persistedHandle ||
        followModalDraft.lastHydratedHandle !== persistedHandle))
  ) {
    handleInput.value = persistedHandle;
    followModalDraft.targetInstanceId = active.instanceId;
    followModalDraft.lastHydratedHandle = persistedHandle;
    followModalDraft.handleDirty = false;
  }

  el<HTMLInputElement>('follow-modal-share-history').checked =
    state.config.settings.shareFollowHistoryAcrossAccounts !== false;

  // PC・スマホ同期設定（背景 tab:runtime-updated で貼付済み・編集中の値を消さない）
  const fs = state.config.settings.followSync;
  if (fs) {
    const tokenInput = el<HTMLInputElement>('follow-sync-token');
    const gistInput = el<HTMLInputElement>('follow-sync-gist');
    const badge = el<HTMLSpanElement>('follow-sync-badge');
    const statusEl = el<HTMLDivElement>('follow-sync-status');

    const persistedToken = fs.githubToken ?? '';
    const persistedGist = fs.gistId ?? '';
    if (
      !followModalDraft.tokenDirty &&
      document.activeElement !== tokenInput &&
      (switchedTarget ||
        tokenInput.value !== persistedToken ||
        followModalDraft.lastHydratedToken !== persistedToken)
    ) {
      tokenInput.value = persistedToken;
      followModalDraft.lastHydratedToken = persistedToken;
    }
    if (
      !followModalDraft.gistDirty &&
      document.activeElement !== gistInput &&
      (switchedTarget ||
        gistInput.value !== persistedGist ||
        followModalDraft.lastHydratedGist !== persistedGist)
    ) {
      gistInput.value = persistedGist;
      followModalDraft.lastHydratedGist = persistedGist;
    }

    const hasCloud = Boolean(fs.githubToken?.trim());
    badge.textContent = hasCloud ? 'クラウド同期' : '未設定';

    const timeStr = formatSyncTime(fs.lastSyncAt);
    if (fs.lastSyncStatus) {
      statusEl.textContent = timeStr
        ? `${fs.lastSyncStatus}（最終: ${timeStr}）`
        : fs.lastSyncStatus;
    } else if (hasCloud) {
      statusEl.textContent = 'GitHub 非公開 Gist で PC・スマホ間を自動同期します';
    } else {
      statusEl.textContent = 'GitHub Token を設定すると PC・スマホ間で自動同期されます';
    }
  }

  const summaryBox = el<HTMLDivElement>('follow-summary-box');
  const summaryList = el<HTMLDivElement>('follow-summary-list');
  const instances = state.config.instances;
  if (instances.length >= 2) {
    let allToday = 0;
    let allUnfollowToday = 0;
    summaryList.innerHTML = '';
    const groups = getServiceGroups();
    for (const grp of groups) {
      grp.accounts.forEach((inst, idx) => {
        const c = inst.followCountToday ?? 0;
        const u = inst.unfollowCountToday ?? 0;
        allToday += c;
        allUnfollowToday += u;
        if (c > 0 || u > 0 || inst.instanceId === active.instanceId) {
          const row = document.createElement('div');
          row.className = 'follow-summary-row';
          const lbl = getAccountDisplayLabel(inst, idx, grp.displayName);
          const nameSpan = document.createElement('span');
          nameSpan.textContent = inst.detectedHandle
            ? `${grp.displayName} · ${lbl} (@${inst.detectedHandle})`
            : `${grp.displayName} · ${lbl}`;
          const cntSpan = document.createElement('strong');
          cntSpan.textContent = u > 0 ? `+${c} / -${u} 回` : `${c} 回`;
          row.appendChild(nameSpan);
          row.appendChild(cntSpan);
          summaryList.appendChild(row);
        }
      });
    }
    el<HTMLElement>('follow-all-today').textContent =
      allUnfollowToday > 0 ? `フォロー ${allToday} / 解除 ${allUnfollowToday} 回` : `${allToday} 回`;
    summaryBox.classList.remove('hidden');
  } else {
    summaryBox.classList.add('hidden');
  }
}

async function openFollowModal(): Promise<void> {
  if (!getCounterTargetInfo().target) return;
  followModalDraft.targetInstanceId = null;
  followModalDraft.handleDirty = false;
  followModalDraft.tokenDirty = false;
  followModalDraft.gistDirty = false;
  try {
    state.config = await omniApi.refreshFollowCounts();
  } catch {
    // ignore
  }
  renderFollowModal();
  el('follow-modal').classList.remove('hidden');
  void refreshFollowHistorySummaryUi(getCounterTargetInfo().target?.instanceId);
  if (followModalRefreshTimer !== null) {
    window.clearInterval(followModalRefreshTimer);
  }
  if (followModalTickTimer !== null) {
    window.clearInterval(followModalTickTimer);
  }
  const triggerFollowRefresh = () => {
    if (followModalRefreshing || el('follow-modal').classList.contains('hidden')) return;
    followModalRefreshing = true;
    void omniApi
      .refreshFollowCounts()
      .then((cfg) => {
        state.config = cfg;
        renderToolbarAndViewport();
        renderFollowModal();
      })
      .catch(() => {})
      .finally(() => {
        followModalRefreshing = false;
      });
  };
  followModalTickTimer = window.setInterval(() => {
    if (el('follow-modal').classList.contains('hidden')) return;
    const expired = updateFollowModalCountdowns();
    if (expired) {
      triggerFollowRefresh();
    }
  }, 1000);
  followModalRefreshTimer = window.setInterval(triggerFollowRefresh, 30000);
  await syncOverlayToMain();
}

async function closeFollowModal(): Promise<void> {
  if (followModalRefreshTimer !== null) {
    window.clearInterval(followModalRefreshTimer);
    followModalRefreshTimer = null;
  }
  if (followModalTickTimer !== null) {
    window.clearInterval(followModalTickTimer);
    followModalTickTimer = null;
  }
  el('follow-modal').classList.add('hidden');
  await syncOverlayToMain();
}

async function toggleHeaderCollapsed(): Promise<void> {
  if (!state.config) return;
  const next = !Boolean(state.config.settings.headerCollapsed);
  await omniApi.updateSettings({ headerCollapsed: next });
}

async function focusAddressBar(): Promise<void> {
  const urlText = state.gmailOpen
    ? state.gmailRuntime?.currentUrl || 'https://mail.google.com/'
    : (() => {
        const active = getActiveInstance();
        const rt = active ? state.runtimeMap.get(active.instanceId) : undefined;
        return rt?.currentUrl || active?.url || '';
      })();
  if (!urlText) return;
  await omniApi.copyText(urlText);
  showToast('URLをクリップボードにコピーしました');
}

async function closeSettingsModal(): Promise<void> {
  el('settings-modal').classList.add('hidden');
  await syncOverlayToMain();
}

async function openGestureModal(): Promise<void> {
  if (!state.config || !gestureModal) return;
  gestureModal.open(state.config.settings.gesture);
  await syncOverlayToMain();
}

async function closeGestureModal(): Promise<void> {
  gestureModal?.close();
  await syncOverlayToMain();
}

function renderTabBar(): void {
  const stripEl = el<HTMLDivElement>('tab-strip');
  const newBtn = el<HTMLButtonElement>('btn-new-subtab');
  const dupBtn = el<HTMLButtonElement>('btn-dup-subtab');
  const closeOthersBtn = el<HTMLButtonElement>('btn-close-other-subtabs');
  const restoreBtn = el<HTMLButtonElement>('btn-restore-subtab');
  const closedCountEl = el<HTMLSpanElement>('closed-tabs-count');

  const active = getActiveInstance();
  const rt = active ? state.runtimeMap.get(active.instanceId) : undefined;
  const tabs = rt?.tabs ?? [];
  el<HTMLDivElement>('main-area').classList.toggle('has-multi-tabs', tabs.length >= 2);

  newBtn.disabled = !active;
  dupBtn.disabled = !active || tabs.length === 0;
  closeOthersBtn.disabled = !active || tabs.length <= 1;
  restoreBtn.disabled = state.closedTabsCount === 0;

  if (state.closedTabsCount > 0) {
    closedCountEl.textContent = String(state.closedTabsCount);
    closedCountEl.classList.remove('hidden');
  } else {
    closedCountEl.classList.add('hidden');
  }

  stripEl.innerHTML = '';
  if (!active || tabs.length === 0) return;

  for (const tab of tabs) {
    const isCurrent = tab.tabId === rt?.activeTabId;
    const chip = document.createElement('div');
    chip.className = 'browser-tab';
    chip.setAttribute('role', 'tab');
    chip.setAttribute('aria-selected', String(isCurrent));
    if (isCurrent) chip.classList.add('active');
    if (tab.isLoading) chip.classList.add('loading');
    chip.title = `${tab.title || active.name}\n${tab.currentUrl}\n（中クリックで閉じる）`;

    chip.addEventListener('click', () => {
      if (!isCurrent || tab.isSleeping || state.gmailOpen) {
        void omniApi.activateSubTab(active.instanceId, tab.tabId);
      }
    });
    chip.addEventListener('auxclick', (e) => {
      if (e.button === 1) {
        e.preventDefault();
        void omniApi.closeSubTab(active.instanceId, tab.tabId).then((msg) => {
          if (msg) showToast(msg);
        });
      }
    });

    const icon = document.createElement('span');
    icon.className = 'browser-tab-icon';
    icon.style.background = active.color;
    if (tab.faviconUrl && isSafeFaviconUrl(tab.faviconUrl)) {
      const img = document.createElement('img');
      img.src = tab.faviconUrl;
      img.alt = '';
      img.onerror = () => {
        icon.textContent = active.badge;
      };
      icon.appendChild(img);
    } else {
      icon.textContent = active.badge;
    }

    const title = document.createElement('span');
    title.className = 'browser-tab-title';
    title.textContent = tab.title || active.name;

    const closeBtn = document.createElement('button');
    closeBtn.type = 'button';
    closeBtn.className = 'browser-tab-close';
    closeBtn.textContent = '✕';
    closeBtn.title = 'このタブを閉じる';
    closeBtn.addEventListener('click', (e) => {
      e.stopPropagation();
      void omniApi.closeSubTab(active.instanceId, tab.tabId).then((msg) => {
        if (msg) showToast(msg);
      });
    });

    chip.appendChild(icon);
    chip.appendChild(title);
    chip.appendChild(closeBtn);
    stripEl.appendChild(chip);
  }
}

function formatJevUsd(usd: number): string {
  if (!Number.isFinite(usd) || usd <= 0) return '$0';
  if (usd < 0.0001) return `$${usd.toFixed(6)}`;
  if (usd < 0.01) {
    const s = usd.toFixed(5).replace(/0+$/, '');
    return `$${s.endsWith('.') ? `${s}0` : s}`;
  }
  if (usd < 1) return `$${usd.toFixed(4)}`;
  return `$${usd.toFixed(2)}`;
}

function formatJevJpy(usd: number): string {
  if (!Number.isFinite(usd) || usd <= 0) return '¥0';
  const jpy = usd * 155;
  if (jpy < 0.01) return `約¥${jpy.toFixed(4)}`;
  if (jpy < 1) return `約¥${jpy.toFixed(2)}`;
  if (jpy < 100) return `約¥${jpy.toFixed(1)}`;
  return `約¥${Math.round(jpy)}`;
}

function formatJevCostCompact(usd: number): string {
  if (!Number.isFinite(usd) || usd <= 0) return '$0 (¥0)';
  return `${formatJevUsd(usd)} (${formatJevJpy(usd)})`;
}

function updateJevThresholdLabel(percent: number): void {
  el<HTMLElement>('jev-threshold-val').textContent = String(percent);
  el<HTMLElement>('jev-threshold-hint').textContent =
    percent <= 48 ? '広めに表示' : percent >= 70 ? '確実な一致のみ' : '標準';
}

function renderJevCategoryChips(selected: string): void {
  const wrap = el<HTMLDivElement>('jev-category-chips');
  wrap.innerHTML = '';
  const merged: string[] = [];
  const pushUnique = (label: string) => {
    const t = label.trim();
    if (!t) return;
    if (!merged.some((x) => x.toLowerCase() === t.toLowerCase())) {
      merged.push(t);
    }
  };
  for (const r of state.jev?.recentCategories ?? []) pushUnique(r);
  for (const p of JEV_PRESET_CATEGORIES) pushUnique(p);

  const selLower = selected.trim().toLowerCase();
  for (const cat of merged.slice(0, 12)) {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'jev-chip';
    if (cat.toLowerCase() === selLower) btn.classList.add('active');
    btn.textContent = cat;
    btn.addEventListener('click', () => {
      el<HTMLInputElement>('jev-category-input').value = cat;
      renderJevCategoryChips(cat);
    });
    wrap.appendChild(btn);
  }
}

function renderJevUi(): void {
  const jev = state.jev;
  const cat = jev?.category?.trim() || '女の子';
  const active = Boolean(jev?.isActive);
  const busy = Boolean(jev && (jev.checkingRequests > 0 || jev.liveAutoFetching));
  const pillTip = active && jev?.liveInList
    ? `Jev 分類「${cat}」ON（表示 ${jev.liveMatched}件${busy ? '…' : ''} · クリックで設定 / 右クリックでOFF）`
    : active
      ? `Jev 分類「${cat}」ON（クリックで設定 / 右クリックでOFF）`
      : `Jev 分類「${cat}」OFF（クリックで設定 / 右クリックでON）`;

  const pillBtn = el<HTMLButtonElement>('btn-jev-filter');
  const collapsedBtn = el<HTMLButtonElement>('btn-collapsed-jev');
  pillBtn.title = pillTip;
  collapsedBtn.title = pillTip;
  pillBtn.setAttribute('aria-label', pillTip);
  collapsedBtn.setAttribute('aria-label', pillTip);
  pillBtn.classList.toggle('jev-active', active);
  collapsedBtn.classList.toggle('jev-active', active);

  const toggleBtn = el<HTMLButtonElement>('btn-bottom-jev-toggle');
  toggleBtn.textContent = active ? 'ON' : 'OFF';
  toggleBtn.classList.toggle('active', active);

  const costLabel = formatJevCostCompact(jev?.totalCostUsd ?? 0);
  const extraStatus = jev && jev.checkingRequests > 0
    ? '（判定中…）'
    : jev?.liveAutoFetching
      ? '（次ページ取得中…）'
      : '';
  const statusText = active && jev?.liveInList
    ? `Jev 分類「${cat}」: 表示 ${jev.liveMatched}件 / 非表示 ${jev.liveHidden}件${extraStatus} · 費用 ${costLabel}`
    : active
      ? `Jev 分類「${cat}」ON（フォロー中・フォロワー一覧で自動絞り込み）· 費用 ${costLabel}`
      : `Jev 分類フィルタ OFF（分類: ${cat}）· 費用 ${costLabel}`;
  el<HTMLSpanElement>('bottom-jev-text').textContent = statusText;

  const errEl = el<HTMLSpanElement>('bottom-jev-error');
  const errDismissBtn = el<HTMLButtonElement>('btn-bottom-jev-error-dismiss');
  if (jev?.lastError && jev.enabled) {
    errEl.textContent = jev.lastError;
    errEl.title = jev.lastError;
    errEl.classList.remove('hidden');
    errDismissBtn.classList.remove('hidden');
  } else {
    errEl.classList.add('hidden');
    errDismissBtn.classList.add('hidden');
  }

  if (jev && !el('jev-modal').classList.contains('hidden')) {
    el<HTMLElement>('jev-cost-total').textContent = `累計: ${formatJevCostCompact(jev.totalCostUsd)}`;
    el<HTMLElement>('jev-cost-session').textContent = `今回の起動中: ${formatJevCostCompact(jev.sessionCostUsd)}`;
    el<HTMLElement>('jev-cost-meta').textContent =
      `通信 ${jev.totalApiCalls}回 · 判定 ${jev.totalJudgedAccounts}件 · 入力 ${jev.totalInputTokens.toLocaleString('ja-JP')} tok · キャッシュ ${jev.cacheEntries}件（$0.042/100万tok・出力無料）`;
  }
}

async function openJevModal(): Promise<void> {
  const jev = await omniApi.getJevState();
  state.jev = jev;

  const catInput = el<HTMLInputElement>('jev-category-input');
  const keyInput = el<HTMLInputElement>('jev-api-key');
  const enabledInput = el<HTMLInputElement>('jev-enabled');
  const thresholdInput = el<HTMLInputElement>('jev-threshold');
  const testResultEl = el<HTMLDivElement>('jev-test-result');

  catInput.value = jev.category || '女の子';
  keyInput.value = jev.apiKey || '';
  keyInput.type = 'password';
  el<HTMLButtonElement>('btn-jev-toggle-key').textContent = '表示';
  enabledInput.checked = jev.hasApiKey ? jev.enabled : true;

  const pct = Math.round(Math.min(0.85, Math.max(0.4, jev.threshold || 0.55)) * 100 / 5) * 5;
  thresholdInput.value = String(pct);
  updateJevThresholdLabel(pct);
  renderJevCategoryChips(catInput.value);

  testResultEl.classList.add('hidden');
  testResultEl.classList.remove('ok', 'err');
  testResultEl.textContent = '';

  el('jev-modal').classList.remove('hidden');
  renderJevUi();
  await syncOverlayToMain();
  catInput.focus();
  catInput.select();
}

async function closeJevModal(): Promise<void> {
  el('jev-modal').classList.add('hidden');
  await syncOverlayToMain();
}

async function quickToggleJevFilter(): Promise<void> {
  const jev = state.jev ?? (await omniApi.getJevState());
  state.jev = jev;
  if (!jev.hasApiKey) {
    await openJevModal();
    return;
  }
  const nextEnabled = !jev.enabled;
  state.jev = await omniApi.updateJevSettings({ enabled: nextEnabled });
  renderJevUi();
  showToast(
    nextEnabled
      ? `Jev 分類フィルタ ON（「${state.jev.category}」）`
      : 'Jev 分類フィルタ OFF'
  );
}

async function saveJevModal(): Promise<void> {
  const rawKey = el<HTMLInputElement>('jev-api-key').value.trim();
  const rawCat = el<HTMLInputElement>('jev-category-input').value.trim() || '女の子';
  const wantEnabled = el<HTMLInputElement>('jev-enabled').checked;
  const pct = Number(el<HTMLInputElement>('jev-threshold').value) || 55;
  state.jev = await omniApi.updateJevSettings({
    apiKey: rawKey,
    category: rawCat,
    enabled: wantEnabled && rawKey.length > 0,
    threshold: pct / 100
  });
  renderJevUi();
  await closeJevModal();
  if (state.jev.isActive) {
    showToast(`Jev 分類「${state.jev.category}」を適用しました`);
  } else {
    showToast('Jev 分類フィルタ設定を保存しました');
  }
}

async function adjustBottomInset(delta: number): Promise<void> {
  if (!state.config) return;
  const cur = state.config.settings.viewportBottomInset ?? 44;
  const next = Math.max(0, Math.min(160, cur + delta));
  if (next === cur) return;
  await omniApi.updateSettings({ viewportBottomInset: next });
}

function getAccountFilterSettings(): AccountFilterSettings {
  const af = state.config?.settings.accountFilter;
  return {
    enabled: Boolean(af?.enabled),
    minFollowing: typeof af?.minFollowing === 'number' && Number.isFinite(af.minFollowing) ? af.minFollowing : null,
    maxFollowing: typeof af?.maxFollowing === 'number' && Number.isFinite(af.maxFollowing) ? af.maxFollowing : null,
    minFollowers: typeof af?.minFollowers === 'number' && Number.isFinite(af.minFollowers) ? af.minFollowers : null,
    maxFollowers: typeof af?.maxFollowers === 'number' && Number.isFinite(af.maxFollowers) ? af.maxFollowers : null,
    minOnewayHours: typeof af?.minOnewayHours === 'number' && Number.isFinite(af.minOnewayHours) ? af.minOnewayHours : null,
    maxOnewayHours: typeof af?.maxOnewayHours === 'number' && Number.isFinite(af.maxOnewayHours) ? af.maxOnewayHours : null,
    followingGreaterThanFollowers: false
  };
}

function hasAnyAccountFilterCondition(af: AccountFilterSettings): boolean {
  return (
    af.minFollowing != null ||
    af.maxFollowing != null ||
    af.minFollowers != null ||
    af.maxFollowers != null ||
    af.minOnewayHours != null ||
    af.maxOnewayHours != null
  );
}

function isAccountFilterActive(af: AccountFilterSettings): boolean {
  return af.enabled && hasAnyAccountFilterCondition(af);
}

function formatAccountFilterSummary(af: AccountFilterSettings): string {
  const parts: string[] = [];
  if (af.minFollowing != null && af.maxFollowing != null) {
    parts.push(`F ${af.minFollowing.toLocaleString('ja-JP')}〜${af.maxFollowing.toLocaleString('ja-JP')}`);
  } else if (af.minFollowing != null) {
    parts.push(`F ${af.minFollowing.toLocaleString('ja-JP')}以上`);
  } else if (af.maxFollowing != null) {
    parts.push(`F ${af.maxFollowing.toLocaleString('ja-JP')}以下`);
  }
  if (af.minFollowers != null && af.maxFollowers != null) {
    parts.push(`FW ${af.minFollowers.toLocaleString('ja-JP')}〜${af.maxFollowers.toLocaleString('ja-JP')}`);
  } else if (af.minFollowers != null) {
    parts.push(`FW ${af.minFollowers.toLocaleString('ja-JP')}以上`);
  } else if (af.maxFollowers != null) {
    parts.push(`FW ${af.maxFollowers.toLocaleString('ja-JP')}以下`);
  }
  if (af.minOnewayHours != null && af.maxOnewayHours != null) {
    parts.push(`片思い ${af.minOnewayHours.toLocaleString('ja-JP')}〜${af.maxOnewayHours.toLocaleString('ja-JP')}時間`);
  } else if (af.minOnewayHours != null) {
    parts.push(`片思い ${af.minOnewayHours.toLocaleString('ja-JP')}時間以上`);
  } else if (af.maxOnewayHours != null) {
    parts.push(`片思い ${af.maxOnewayHours.toLocaleString('ja-JP')}時間以下`);
  }
  return parts.join(' · ');
}

function parseOptionalCountInput(raw: string, maxBound = 1_000_000_000): number | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const n = Number(trimmed);
  if (!Number.isFinite(n) || n < 0) return null;
  return Math.min(maxBound, Math.floor(n));
}

function syncAccountFilterOnewayChips(): void {
  const minOw = parseOptionalCountInput(el<HTMLInputElement>('af-min-oneway-hours').value, 100_000);
  const maxOw = parseOptionalCountInput(el<HTMLInputElement>('af-max-oneway-hours').value, 100_000);
  document.querySelectorAll<HTMLButtonElement>('[data-af-oneway-hours]').forEach((btn) => {
    const h = Number(btn.dataset.afOnewayHours);
    btn.classList.toggle('active', minOw === h && maxOw == null);
  });
}

function renderAccountFilterUi(): void {
  const af = getAccountFilterSettings();
  const active = isAccountFilterActive(af);
  const summary = formatAccountFilterSummary(af);
  const live = state.accountFilterLive;

  const pillTip = active && live.active
    ? `アカウント条件フィルタ ON（${summary} · 表示 ${live.matched}件 / 非表示 ${live.hidden}件 · クリックで設定 / 右クリックでOFF）`
    : active
      ? `アカウント条件フィルタ ON（${summary} · クリックで設定 / 右クリックでOFF）`
      : summary
        ? `アカウント条件フィルタ OFF（${summary} · クリックで設定 / 右クリックでON）`
        : 'アカウント条件フィルタ（F / FW / 片思い期間 / クリックで設定）';

  const pillBtn = el<HTMLButtonElement>('btn-account-filter');
  const collapsedBtn = el<HTMLButtonElement>('btn-collapsed-account-filter');
  pillBtn.title = pillTip;
  collapsedBtn.title = pillTip;
  pillBtn.setAttribute('aria-label', pillTip);
  collapsedBtn.setAttribute('aria-label', pillTip);
  pillBtn.classList.toggle('af-active', active);
  collapsedBtn.classList.toggle('af-active', active);

  const toggleBtn = el<HTMLButtonElement>('btn-bottom-af-toggle');
  const openBtn = el<HTMLButtonElement>('btn-bottom-af-open');
  const textEl = el<HTMLSpanElement>('bottom-af-text');
  toggleBtn.textContent = active ? '条件ON' : '条件OFF';
  toggleBtn.classList.toggle('active', active);
  openBtn.classList.toggle('active', active);

  let statusText: string;
  if (active && live.active) {
    const busyPart = live.pending > 0
      ? `（取得中 ${live.pending}件）`
      : live.autoFetching
        ? '（次ページ取得中…）'
        : '';
    statusText = `${summary}: 表示 ${live.matched}件 / 非表示 ${live.hidden}件${busyPart}`;
  } else if (active) {
    statusText = `条件ON（${summary}）`;
  } else if (summary) {
    statusText = `条件OFF（${summary}）`;
  } else {
    statusText = '条件フィルタ OFF';
  }
  textEl.textContent = statusText;

  if (!el('account-filter-modal').classList.contains('hidden')) {
    const banner = el<HTMLDivElement>('af-live-banner');
    if (active && live.active) {
      const busy = live.pending > 0
        ? ` · 取得中 ${live.pending}件`
        : live.autoFetching
          ? ' · 次ページ取得中…'
          : '';
      banner.textContent = `適用中（${summary}）: 表示 ${live.matched}件 / 非表示 ${live.hidden}件${busy}`;
      banner.classList.remove('hidden');
    } else {
      banner.classList.add('hidden');
    }
  }
}

async function openAccountFilterModal(): Promise<void> {
  const af = getAccountFilterSettings();
  el<HTMLInputElement>('af-enabled').checked = hasAnyAccountFilterCondition(af) ? af.enabled : true;
  el<HTMLInputElement>('af-min-following').value = af.minFollowing != null ? String(af.minFollowing) : '';
  el<HTMLInputElement>('af-max-following').value = af.maxFollowing != null ? String(af.maxFollowing) : '';
  el<HTMLInputElement>('af-min-followers').value = af.minFollowers != null ? String(af.minFollowers) : '';
  el<HTMLInputElement>('af-max-followers').value = af.maxFollowers != null ? String(af.maxFollowers) : '';
  el<HTMLInputElement>('af-min-oneway-hours').value = af.minOnewayHours != null ? String(af.minOnewayHours) : '';
  el<HTMLInputElement>('af-max-oneway-hours').value = af.maxOnewayHours != null ? String(af.maxOnewayHours) : '';
  syncAccountFilterOnewayChips();

  el('account-filter-modal').classList.remove('hidden');
  renderAccountFilterUi();
  await syncOverlayToMain();
  el<HTMLInputElement>('af-min-following').focus();
}

async function closeAccountFilterModal(): Promise<void> {
  el('account-filter-modal').classList.add('hidden');
  await syncOverlayToMain();
}

async function quickToggleAccountFilter(): Promise<void> {
  const af = getAccountFilterSettings();
  if (!hasAnyAccountFilterCondition(af)) {
    await openAccountFilterModal();
    return;
  }
  const next: AccountFilterSettings = { ...af, enabled: !af.enabled };
  await omniApi.updateSettings({ accountFilter: next });
  showToast(
    next.enabled
      ? `アカウント条件フィルタ ON（${formatAccountFilterSummary(next)}）`
      : 'アカウント条件フィルタ OFF'
  );
}

async function saveAccountFilterModal(): Promise<void> {
  let minFollowing = parseOptionalCountInput(el<HTMLInputElement>('af-min-following').value);
  let maxFollowing = parseOptionalCountInput(el<HTMLInputElement>('af-max-following').value);
  if (minFollowing != null && maxFollowing != null && minFollowing > maxFollowing) {
    [minFollowing, maxFollowing] = [maxFollowing, minFollowing];
  }
  let minFollowers = parseOptionalCountInput(el<HTMLInputElement>('af-min-followers').value);
  let maxFollowers = parseOptionalCountInput(el<HTMLInputElement>('af-max-followers').value);
  if (minFollowers != null && maxFollowers != null && minFollowers > maxFollowers) {
    [minFollowers, maxFollowers] = [maxFollowers, minFollowers];
  }
  let minOnewayHours = parseOptionalCountInput(el<HTMLInputElement>('af-min-oneway-hours').value, 100_000);
  let maxOnewayHours = parseOptionalCountInput(el<HTMLInputElement>('af-max-oneway-hours').value, 100_000);
  if (minOnewayHours != null && maxOnewayHours != null && minOnewayHours > maxOnewayHours) {
    [minOnewayHours, maxOnewayHours] = [maxOnewayHours, minOnewayHours];
  }
  const wantEnabled = el<HTMLInputElement>('af-enabled').checked;
  const next: AccountFilterSettings = {
    enabled:
      wantEnabled &&
      (minFollowing != null ||
        maxFollowing != null ||
        minFollowers != null ||
        maxFollowers != null ||
        minOnewayHours != null ||
        maxOnewayHours != null),
    minFollowing,
    maxFollowing,
    minFollowers,
    maxFollowers,
    minOnewayHours,
    maxOnewayHours,
    followingGreaterThanFollowers: false
  };
  await omniApi.updateSettings({ accountFilter: next });
  await closeAccountFilterModal();
  if (isAccountFilterActive(next)) {
    showToast(`条件フィルタを適用しました（${formatAccountFilterSummary(next)}）`);
  } else {
    showToast('アカウント条件フィルタをOFFにしました');
  }
}

async function clearAccountFilterSettings(): Promise<void> {
  el<HTMLInputElement>('af-enabled').checked = false;
  el<HTMLInputElement>('af-min-following').value = '';
  el<HTMLInputElement>('af-max-following').value = '';
  el<HTMLInputElement>('af-min-followers').value = '';
  el<HTMLInputElement>('af-max-followers').value = '';
  el<HTMLInputElement>('af-min-oneway-hours').value = '';
  el<HTMLInputElement>('af-max-oneway-hours').value = '';
  syncAccountFilterOnewayChips();
  await omniApi.updateSettings({
    accountFilter: {
      enabled: false,
      minFollowing: null,
      maxFollowing: null,
      minFollowers: null,
      maxFollowers: null,
      minOnewayHours: null,
      maxOnewayHours: null,
      followingGreaterThanFollowers: false
    }
  });
  await closeAccountFilterModal();
  showToast('アカウント条件フィルタをクリアしました');
}

function renderAll(): void {
  recordLastActiveForCurrent();
  applyThemeAndLayout();
  renderSidebar();
  renderAccountBar();
  renderToolbarAndViewport();
  renderTabBar();
  renderAccountFilterUi();
  renderJevUi();
  if (state.config?.settings.gesture) {
    gestureModal?.syncSettings(state.config.settings.gesture);
  }
  const catalogModal = el('catalog-modal');
  if (!catalogModal.classList.contains('hidden')) {
    const activeEl = document.activeElement;
    const isEditingCatalogInput =
      (activeEl instanceof HTMLInputElement ||
        activeEl instanceof HTMLTextAreaElement ||
        activeEl instanceof HTMLSelectElement) &&
      catalogModal.contains(activeEl);
    if (!isEditingCatalogInput) {
      renderCatalog();
    }
  }
  const headerAddModal = el('header-add-modal');
  if (
    !headerAddModal.classList.contains('hidden') &&
    el('confirm-modal').classList.contains('hidden')
  ) {
    const activeEl = document.activeElement;
    const isEditingHeaderAddInput =
      (activeEl instanceof HTMLInputElement ||
        activeEl instanceof HTMLTextAreaElement ||
        activeEl instanceof HTMLSelectElement) &&
      headerAddModal.contains(activeEl);
    if (!isEditingHeaderAddInput) {
      refreshHeaderAddModal();
    }
  }
}

function bindEvents(): void {
  // Sidebar
  el<HTMLInputElement>('sidebar-filter').addEventListener('input', (e) => {
    state.sidebarFilterQuery = (e.target as HTMLInputElement).value;
    renderSidebar();
  });

  el<HTMLButtonElement>('btn-open-catalog').addEventListener('click', () => void openCatalogModal('all'));
  el<HTMLButtonElement>('btn-empty-add').addEventListener('click', () => void openCatalogModal('all'));
  el<HTMLButtonElement>('btn-open-archived').addEventListener('click', () =>
    void openCatalogModal('archived')
  );
  el<HTMLButtonElement>('btn-open-settings').addEventListener('click', () => void openSettingsModal());

  // Archived logins modals & purge-all
  el<HTMLButtonElement>('btn-purge-all-archived').addEventListener('click', async (e) => {
    const count = state.config?.archivedInstances?.length ?? 0;
    if (count === 0) return;
    const btn = e.currentTarget as HTMLElement | null;
    const ok = await openConfirmDialog({
      title: 'ログイン記憶をすべて完全削除',
      message: `保存されている ${count} 件のログイン記憶（Cookie・プロファイル）をすべて完全削除しますか？\n※ この操作は取り消せません。`,
      confirmLabel: 'すべて完全削除',
      danger: true,
      anchorEl: btn,
      anchorPoint: { x: e.clientX, y: e.clientY }
    });
    if (!ok) return;
    const removed = await omniApi.purgeAllArchivedTabs();
    showToast(`ログイン記憶 ${removed} 件を完全削除しました`);
  });

  el<HTMLButtonElement>('btn-close-archived-pick').addEventListener('click', () =>
    void closeArchivedPickModal()
  );
  el<HTMLButtonElement>('btn-archived-pick-cancel').addEventListener('click', () =>
    void closeArchivedPickModal()
  );
  el<HTMLDivElement>('archived-pick-modal').addEventListener('click', (e) => {
    if (e.target === el('archived-pick-modal')) {
      void closeArchivedPickModal();
    }
  });
  el<HTMLButtonElement>('btn-archived-pick-new').addEventListener('click', async () => {
    const action = pendingNewAccountAction;
    await closeArchivedPickModal();
    if (action) {
      await action();
    }
  });

  // Header account switcher add & scope buttons
  el<HTMLButtonElement>('btn-account-scope').addEventListener('click', async () => {
    const nextScope = isHeaderAllAccountsScope() ? 'service' : 'all';
    await omniApi.updateSettings({ headerAccountScope: nextScope });
    showToast(
      nextScope === 'all'
        ? 'ヘッダーに全SNSのアカウントを並べて表示します'
        : 'ヘッダーを現在のSNSのアカウントのみに切り替えました'
    );
  });
  el<HTMLButtonElement>('btn-close-header-add').addEventListener('click', () =>
    void closeHeaderAddModal()
  );
  el<HTMLButtonElement>('btn-header-add-cancel').addEventListener('click', () =>
    void closeHeaderAddModal()
  );
  el<HTMLDivElement>('header-add-modal').addEventListener('click', (e) => {
    if (e.target === el('header-add-modal')) {
      void closeHeaderAddModal();
    }
  });
  el<HTMLSelectElement>('header-add-service-select').addEventListener('change', (e) => {
    headerAddSelectedServiceKey = (e.target as HTMLSelectElement).value;
    headerAddSelectedTarget = '';
    renderHeaderAddOptions();
  });
  el<HTMLButtonElement>('btn-header-add-show-all-archived').addEventListener('click', () => {
    headerAddSelectedServiceKey = HEADER_ADD_ALL_ARCHIVED_KEY;
    headerAddSelectedTarget = '';
    el<HTMLSelectElement>('header-add-service-select').value = HEADER_ADD_ALL_ARCHIVED_KEY;
    renderHeaderAddOptions();
  });
  el<HTMLButtonElement>('btn-header-add-catalog').addEventListener('click', async () => {
    await closeHeaderAddModal();
    await openCatalogModal('all');
  });
  el<HTMLButtonElement>('btn-header-add-delete').addEventListener('click', (e) => {
    void deleteSelectedHeaderAddArchived(e);
  });
  el<HTMLButtonElement>('btn-header-add-confirm').addEventListener('click', () => {
    void confirmHeaderAddSelection();
  });

  el<HTMLButtonElement>('btn-add-account').addEventListener('click', () => {
    void openHeaderAddModal();
  });

  // Toolbar actions
  const runActiveAction = async (action: string) => {
    if (
      state.gmailOpen &&
      (action === 'back' ||
        action === 'forward' ||
        action === 'reload' ||
        action === 'hard-reload' ||
        action === 'home' ||
        action === 'open-external' ||
        action === 'devtools')
    ) {
      await omniApi.gmailAction(action);
      return;
    }
    const active = getActiveInstance();
    if (!active) return;
    await omniApi.tabAction(active.instanceId, action);
  };

  el<HTMLButtonElement>('btn-back').addEventListener('click', () => void runActiveAction('back'));
  el<HTMLButtonElement>('btn-forward').addEventListener('click', () => void runActiveAction('forward'));
  el<HTMLButtonElement>('btn-reload').addEventListener('click', (e) => {
    void runActiveAction(e.shiftKey ? 'hard-reload' : 'reload');
  });
  el<HTMLButtonElement>('btn-home').addEventListener('click', () => void runActiveAction('home'));
  el<HTMLButtonElement>('btn-open-external').addEventListener('click', () => void runActiveAction('open-external'));
  el<HTMLButtonElement>('btn-toggle-ua').addEventListener('click', async () => {
    const active = getActiveInstance();
    if (!active) return;
    await omniApi.tabAction(active.instanceId, 'toggle-ua');
    showToast(active.uaMode === 'desktop' ? 'モバイル版UAへ切り替えました' : 'PC版UAへ切り替えました');
  });
  el<HTMLButtonElement>('btn-toggle-mute').addEventListener('click', () => void runActiveAction('toggle-mute'));
  el<HTMLButtonElement>('btn-zoom-out').addEventListener('click', () => void runActiveAction('zoom-out'));
  el<HTMLButtonElement>('btn-zoom-reset').addEventListener('click', () => void runActiveAction('zoom-reset'));
  el<HTMLButtonElement>('btn-zoom-in').addEventListener('click', () => void runActiveAction('zoom-in'));
  el<HTMLButtonElement>('btn-sleep-tab').addEventListener('click', async () => {
    const active = getActiveInstance();
    if (!active) return;
    const title = getActiveDisplayTitle();
    await omniApi.tabAction(active.instanceId, 'sleep');
    showToast(`「${title}」を休止しました（メモリ解放）`);
  });
  el<HTMLButtonElement>('btn-clear-session').addEventListener('click', async (e) => {
    const active = getActiveInstance();
    if (!active) return;
    const title = getActiveDisplayTitle();
    const clearBtn = e.currentTarget as HTMLElement | null;
    const ok = await openConfirmDialog({
      title: 'ログイン情報を初期化',
      message: `「${title}」のCookie・ログイン情報・キャッシュをすべて削除しますか？\n（他のアカウント・サービスには影響しません）`,
      confirmLabel: '初期化する',
      danger: true,
      anchorEl: clearBtn,
      anchorPoint: { x: e.clientX, y: e.clientY }
    });
    if (!ok) return;
    await omniApi.tabAction(active.instanceId, 'clear-session');
    showToast(`「${title}」のセッションを初期化しました`);
  });
  el<HTMLButtonElement>('btn-gesture-settings').addEventListener('click', () => void openGestureModal());
  el<HTMLButtonElement>('btn-devtools').addEventListener('click', () => void runActiveAction('devtools'));

  // Multi-Tab Bar actions
  el<HTMLButtonElement>('btn-new-subtab').addEventListener('click', async () => {
    const active = getActiveInstance();
    if (!active) return;
    try {
      await omniApi.createSubTab(active.instanceId);
    } catch (err) {
      showToast(String(err));
    }
  });
  el<HTMLDivElement>('tab-strip').addEventListener('dblclick', (e) => {
    if (e.target !== el('tab-strip')) return;
    const active = getActiveInstance();
    if (!active) return;
    void omniApi.createSubTab(active.instanceId);
  });
  el<HTMLButtonElement>('btn-dup-subtab').addEventListener('click', async () => {
    const active = getActiveInstance();
    const rt = active ? state.runtimeMap.get(active.instanceId) : undefined;
    if (!active || !rt?.activeTabId) return;
    try {
      await omniApi.duplicateSubTab(active.instanceId, rt.activeTabId);
    } catch (err) {
      showToast(String(err));
    }
  });
  el<HTMLButtonElement>('btn-close-other-subtabs').addEventListener('click', async () => {
    const active = getActiveInstance();
    const rt = active ? state.runtimeMap.get(active.instanceId) : undefined;
    if (!active || !rt?.activeTabId) return;
    const closed = await omniApi.closeOtherSubTabs(active.instanceId, rt.activeTabId);
    if (closed > 0) showToast(`他のタブ ${closed} 枚を閉じました`);
  });
  el<HTMLButtonElement>('btn-restore-subtab').addEventListener('click', async () => {
    try {
      const msg = await omniApi.restoreClosedTab();
      showToast(msg);
    } catch (err) {
      showToast(String(err));
    }
  });

  el<HTMLButtonElement>('btn-hisator-ad').addEventListener('click', () => {
    void omniApi.openExternalUrl('https://hisator-notebook.com/');
  });

  const toggleGmail = () => {
    void omniApi.toggleGmail();
  };
  el<HTMLButtonElement>('btn-open-gmail').addEventListener('click', toggleGmail);
  el<HTMLButtonElement>('btn-collapsed-gmail').addEventListener('click', toggleGmail);

  el<HTMLButtonElement>('btn-copy-url').addEventListener('click', async () => {
    const urlText = state.gmailOpen
      ? state.gmailRuntime?.currentUrl || 'https://mail.google.com/'
      : (() => {
          const active = getActiveInstance();
          const rt = active ? state.runtimeMap.get(active.instanceId) : undefined;
          return rt?.currentUrl || active?.url || '';
        })();
    if (!urlText) return;
    await omniApi.copyText(urlText);
    showToast('URLをクリップボードにコピーしました');
  });

  // Placeholder buttons
  el<HTMLButtonElement>('btn-wake-tab').addEventListener('click', () => void runActiveAction('wake'));
  el<HTMLButtonElement>('btn-error-reload').addEventListener('click', () => void runActiveAction('reload'));
  el<HTMLButtonElement>('btn-error-external').addEventListener('click', () => void runActiveAction('open-external'));

  // Catalog modal
  el<HTMLButtonElement>('btn-close-catalog').addEventListener('click', () => void closeCatalogModal());
  el<HTMLDivElement>('catalog-modal').addEventListener('click', (e) => {
    if (e.target === el('catalog-modal')) {
      void closeCatalogModal();
    }
  });
  el<HTMLInputElement>('catalog-search').addEventListener('input', (e) => {
    state.catalogSearchQuery = (e.target as HTMLInputElement).value;
    if (state.selectedCatalogCategory === 'custom' && state.catalogSearchQuery.trim()) {
      state.selectedCatalogCategory = 'all';
    }
    renderCatalog();
  });
  el<HTMLButtonElement>('btn-catalog-reset-order').addEventListener('click', async () => {
    await omniApi.updateSettings({ catalogOrder: [] });
    showToast('カタログの表示順を初期順に戻しました');
  });

  el<HTMLFormElement>('custom-service-form').addEventListener('submit', async (e) => {
    e.preventDefault();
    const name = el<HTMLInputElement>('custom-name').value.trim();
    const rawUrl = el<HTMLInputElement>('custom-url').value.trim();
    const normalized = normalizeServiceUrl(rawUrl);
    if (!normalized) {
      showToast('有効な http:// または https:// URL を入力してください');
      return;
    }
    const category = el<HTMLSelectElement>('custom-category').value as ServiceCategory;
    const uaMode = el<HTMLSelectElement>('custom-ua').value as UserAgentMode;
    const color = el<HTMLInputElement>('custom-color').value;

    await addServiceAndCloseCatalog({
      serviceId: 'custom',
      name: name || 'カスタムSNS',
      accountLabel: 'メイン',
      category,
      url: normalized,
      color,
      badge: makeBadgeText(name || 'SN'),
      uaMode
    });
    el<HTMLFormElement>('custom-service-form').reset();
  });

  // Edit / detailed add modal
  el<HTMLButtonElement>('btn-close-edit').addEventListener('click', () => void closeEditModal());
  el<HTMLButtonElement>('btn-cancel-edit').addEventListener('click', () => void closeEditModal());
  el<HTMLFormElement>('edit-service-form').addEventListener('submit', async (e) => {
    e.preventDefault();
    const accountLabel = el<HTMLInputElement>('edit-account-label').value.trim();
    const name = el<HTMLInputElement>('edit-name').value.trim();
    const normalized = normalizeServiceUrl(el<HTMLInputElement>('edit-url').value);
    if (!normalized) {
      showToast('有効なURLを入力してください');
      return;
    }
    const uaMode = el<HTMLSelectElement>('edit-ua').value as UserAgentMode;
    const color = el<HTMLInputElement>('edit-color').value;
    const notificationsEnabled = el<HTMLInputElement>('edit-notifications').checked;

    if (state.editingMode === 'create' && state.editingTemplate) {
      const tpl = state.editingTemplate;
      await addServiceAndCloseCatalog({
        serviceId: tpl.id,
        name: name || tpl.name,
        accountLabel: accountLabel || 'メイン',
        category: tpl.category,
        url: normalized,
        color,
        badge: tpl.badge,
        uaMode
      });
    } else if (state.editingMode === 'edit' && state.editingInstanceId) {
      const targetId = state.editingInstanceId;
      const existing = state.config?.instances.find((x) => x.instanceId === targetId);
      await omniApi.updateTab(targetId, {
        name: name || existing?.name || 'SNS',
        accountLabel,
        url: normalized,
        color,
        notificationsEnabled
      });
      if (existing && existing.uaMode !== uaMode) {
        await omniApi.tabAction(targetId, 'toggle-ua');
      }
      await closeEditModal();
      showToast('アカウント・サービス設定を保存しました');
    }
  });

  // Follow counter & collapsible header
  el<HTMLButtonElement>('btn-toggle-header').addEventListener('click', () => void toggleHeaderCollapsed());
  el<HTMLButtonElement>('btn-collapsed-new-subtab').addEventListener('click', async () => {
    const active = getActiveInstance();
    if (!active) return;
    try {
      await omniApi.createSubTab(active.instanceId);
    } catch (err) {
      showToast(String(err));
    }
  });
  el<HTMLButtonElement>('btn-collapsed-reload').addEventListener('click', (e) =>
    void runActiveAction(e.shiftKey ? 'hard-reload' : 'reload')
  );
  const followCounterBtn = el<HTMLButtonElement>('btn-follow-counter');
  const collapsedFollowCounterBtn = el<HTMLButtonElement>('btn-collapsed-follow');
  followCounterBtn.addEventListener('click', () => void openFollowModal());
  collapsedFollowCounterBtn.addEventListener('click', () => void openFollowModal());
  const refreshHeaderFollowTooltip = () => updateFollowCounterTooltip(true);
  followCounterBtn.addEventListener('mouseenter', refreshHeaderFollowTooltip);
  followCounterBtn.addEventListener('focus', refreshHeaderFollowTooltip);
  collapsedFollowCounterBtn.addEventListener('mouseenter', refreshHeaderFollowTooltip);
  collapsedFollowCounterBtn.addEventListener('focus', refreshHeaderFollowTooltip);
  window.addEventListener('focus', () => {
    const instances = state.config?.instances;
    if (!instances || instances.length === 0) return;
    const nowSecs = Math.floor(Date.now() / 1000);
    if (instances.some((inst) => hasExpiredFollowCounter(inst, nowSecs))) {
      refreshFollowCountsSilently();
    } else {
      updateFollowCounterTooltip(false);
    }
  });
  el<HTMLButtonElement>('btn-close-follow').addEventListener('click', () => void closeFollowModal());
  el<HTMLDivElement>('follow-modal').addEventListener('click', (e) => {
    if (e.target === el('follow-modal')) {
      void closeFollowModal();
    }
  });
  const applyFollowWindowHours = async (rawHours: number) => {
    if (!Number.isFinite(rawHours)) return;
    const clamped = Math.max(1, Math.min(168, Math.round(rawHours)));
    await omniApi.updateSettings({ followWindowHours: clamped });
    showToast(`フォロー集計時間を直近 ${clamped} 時間に変更しました`);
  };
  document.querySelectorAll<HTMLButtonElement>('[data-follow-window-hours]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const h = Number(btn.dataset.followWindowHours);
      if (Number.isFinite(h)) {
        void applyFollowWindowHours(h);
      }
    });
  });
  el<HTMLButtonElement>('btn-follow-window-apply').addEventListener('click', () => {
    const val = Number(el<HTMLInputElement>('follow-window-hours-input').value);
    void applyFollowWindowHours(val);
  });
  el<HTMLInputElement>('follow-window-hours-input').addEventListener('keydown', (e) => {
    if (e.key === 'Enter') {
      e.preventDefault();
      const val = Number((e.target as HTMLInputElement).value);
      void applyFollowWindowHours(val);
    }
  });
  el<HTMLButtonElement>('btn-follow-inc').addEventListener('click', async () => {
    const target = getCounterTargetInfo().target;
    if (!target) return;
    await omniApi.adjustFollowCount(target.instanceId, 1);
  });
  el<HTMLButtonElement>('btn-follow-dec').addEventListener('click', async () => {
    const target = getCounterTargetInfo().target;
    if (!target) return;
    await omniApi.adjustFollowCount(target.instanceId, -1);
  });
  el<HTMLButtonElement>('btn-follow-reset-today').addEventListener('click', async () => {
    const target = getCounterTargetInfo().target;
    if (!target) return;
    await omniApi.resetFollowCount(target.instanceId, false);
    showToast('指定時間内のフォロー回数をリセットしました');
  });
  el<HTMLButtonElement>('btn-unfollow-inc').addEventListener('click', async () => {
    const target = getCounterTargetInfo().target;
    if (!target) return;
    await omniApi.adjustUnfollowCount(target.instanceId, 1);
  });
  el<HTMLButtonElement>('btn-unfollow-dec').addEventListener('click', async () => {
    const target = getCounterTargetInfo().target;
    if (!target) return;
    await omniApi.adjustUnfollowCount(target.instanceId, -1);
  });
  el<HTMLButtonElement>('btn-unfollow-reset-today').addEventListener('click', async () => {
    const target = getCounterTargetInfo().target;
    if (!target) return;
    await omniApi.resetUnfollowCount(target.instanceId, false);
    showToast('指定時間内のアンフォロー回数をリセットしました');
  });

  const saveFollowHandle = async () => {
    const target = getCounterTargetInfo().target;
    if (!target) return;
    const raw = el<HTMLInputElement>('follow-handle-input').value.trim();
    try {
      const updated = await omniApi.setFollowHandle(target.instanceId, raw);
      const resolvedHandle = updated.detectedHandle ?? '';
      el<HTMLInputElement>('follow-handle-input').value = resolvedHandle;
      followModalDraft.handleDirty = false;
      followModalDraft.lastHydratedHandle = resolvedHandle;
      showToast(
        updated.detectedHandle
          ? `同期アカウントを @${updated.detectedHandle} に設定しました`
          : '同期アカウントIDをクリアしました'
      );
    } catch (err) {
      showToast(String(err));
    }
  };
  el<HTMLButtonElement>('btn-follow-save-handle').addEventListener('click', () => void saveFollowHandle());
  el<HTMLInputElement>('follow-handle-input').addEventListener('input', () => {
    followModalDraft.handleDirty = true;
  });
  el<HTMLInputElement>('follow-handle-input').addEventListener('keydown', (e) => {
    if (e.key === 'Enter') {
      e.preventDefault();
      void saveFollowHandle();
    }
  });

  el<HTMLButtonElement>('btn-follow-open-github-token').addEventListener('click', () => {
    void omniApi.openExternalUrl(
      'https://github.com/settings/tokens/new?scopes=gist&description=MultiDock%20Follow%20Sync'
    );
  });

  el<HTMLInputElement>('follow-sync-token').addEventListener('input', (e) => {
    const inp = e.target as HTMLInputElement;
    followModalDraft.tokenDirty = true;
    const parsed = parseSharedSyncConfig(inp.value);
    if (parsed) {
      inp.value = parsed.token;
      el<HTMLInputElement>('follow-sync-gist').value = parsed.gistId;
      followModalDraft.gistDirty = true;
      showToast('コピーした同期設定を自動入力しました');
    }
  });
  el<HTMLInputElement>('follow-sync-gist').addEventListener('input', () => {
    followModalDraft.gistDirty = true;
  });

  el<HTMLButtonElement>('btn-follow-sync-now').addEventListener('click', async () => {
    const btn = el<HTMLButtonElement>('btn-follow-sync-now');
    const githubToken = el<HTMLInputElement>('follow-sync-token').value.trim();
    const gistId = el<HTMLInputElement>('follow-sync-gist').value.trim();
    if (githubToken && !isValidGitHubToken(githubToken)) {
      showToast('GitHub Token の形式が不正です（空白や改行を含めないでください）');
      return;
    }
    if (!isValidGistId(gistId)) {
      showToast('Gist ID の形式が不正です（半角英数字・ハイフン・アンダースコアのみ有効）');
      return;
    }
    btn.disabled = true;
    btn.textContent = '同期中...';
    try {
      await omniApi.updateFollowSyncSettings({ githubToken, gistId });
      const res = await omniApi.syncFollowNow();
      const resolvedToken = res.githubToken ?? githubToken;
      const resolvedGist = res.gistId ?? gistId;
      el<HTMLInputElement>('follow-sync-token').value = resolvedToken;
      el<HTMLInputElement>('follow-sync-gist').value = resolvedGist;
      followModalDraft.tokenDirty = false;
      followModalDraft.gistDirty = false;
      followModalDraft.lastHydratedToken = resolvedToken;
      followModalDraft.lastHydratedGist = resolvedGist;
      showToast(res.lastSyncStatus || '同期が完了しました');
    } catch (err) {
      showToast(String(err));
    } finally {
      btn.disabled = false;
      btn.textContent = '保存して今すぐ同期';
    }
  });

  el<HTMLButtonElement>('btn-follow-sync-copy').addEventListener('click', async () => {
    const token = el<HTMLInputElement>('follow-sync-token').value.trim();
    const gistId = el<HTMLInputElement>('follow-sync-gist').value.trim();
    if (!token) {
      showToast('先に GitHub Token を入力・同期してからコピーしてください');
      return;
    }
    if (!isValidGitHubToken(token) || !isValidGistId(gistId)) {
      showToast('GitHub Token または Gist ID の形式が不正です');
      return;
    }
    const payload = `OMNISNS_SYNC_V1:${JSON.stringify({ token, gistId })}`;
    await omniApi.copyText(payload);
    showToast('同期設定をコピーしました（スマホ側の「貼付して適用」で反映できます）');
  });

  el<HTMLButtonElement>('btn-follow-sync-paste').addEventListener('click', async () => {
    try {
      const clip = await navigator.clipboard.readText();
      const parsed = parseSharedSyncConfig(clip);
      if (!parsed) {
        showToast('クリップボードに有効な同期設定がありません');
        return;
      }
      el<HTMLInputElement>('follow-sync-token').value = parsed.token;
      el<HTMLInputElement>('follow-sync-gist').value = parsed.gistId;
      followModalDraft.tokenDirty = true;
      followModalDraft.gistDirty = true;
      await omniApi.updateFollowSyncSettings({
        githubToken: parsed.token,
        gistId: parsed.gistId
      });
      const res = await omniApi.syncFollowNow();
      const resolvedToken = res.githubToken ?? parsed.token;
      const resolvedGist = res.gistId ?? parsed.gistId;
      el<HTMLInputElement>('follow-sync-token').value = resolvedToken;
      el<HTMLInputElement>('follow-sync-gist').value = resolvedGist;
      followModalDraft.tokenDirty = false;
      followModalDraft.gistDirty = false;
      followModalDraft.lastHydratedToken = resolvedToken;
      followModalDraft.lastHydratedGist = resolvedGist;
      showToast(res.lastSyncStatus || '同期設定を適用しました');
    } catch (err) {
      showToast(`貼付に失敗しました: ${String(err)}`);
    }
  });

  // Follow history controls (Follow Counter modal & App Settings modal)
  el<HTMLInputElement>('follow-modal-share-history').addEventListener('change', async (e) => {
    const checked = (e.target as HTMLInputElement).checked;
    try {
      await omniApi.updateSettings({ shareFollowHistoryAcrossAccounts: checked });
      showToast(
        checked
          ? '一度フォローしたユーザー履歴をアカウント間で共有します'
          : 'フォロー履歴をアカウントごとに分離しました'
      );
    } catch (err) {
      showToast(String(err));
    }
  });

  const handleClearFollowHistory = async (
    instanceId: string | undefined,
    e: MouseEvent
  ): Promise<void> => {
    const btn = e.currentTarget as HTMLElement | null;
    const isSingle = Boolean(instanceId);
    const ok = await openConfirmDialog({
      title: isSingle ? 'このアカウントのフォロー履歴を消去' : 'すべてのフォロー履歴を消去',
      message: isSingle
        ? 'このアカウントで記録された「一度フォロー／申請した相手」の履歴を消去しますか？\n※ この操作は取り消せません。'
        : '全アカウントで記録された「一度フォロー／申請した相手」の履歴をすべて消去しますか？\n※ この操作は取り消せません。',
      confirmLabel: '消去する',
      danger: true,
      anchorEl: btn,
      anchorPoint: { x: e.clientX, y: e.clientY }
    });
    if (!ok) return;
    try {
      await omniApi.clearFollowHistory(isSingle ? 'current' : 'all', instanceId ?? null);
      await refreshFollowHistorySummaryUi(getCounterTargetInfo().target?.instanceId);
      showToast(
        isSingle
          ? 'このアカウントのフォロー履歴を消去しました'
          : 'すべてのフォロー履歴を消去しました'
      );
    } catch (err) {
      showToast(String(err));
    }
  };

  el<HTMLButtonElement>('btn-follow-history-clear-current').addEventListener('click', (e) => {
    const target = getCounterTargetInfo().target;
    if (!target) return;
    void handleClearFollowHistory(target.instanceId, e);
  });
  el<HTMLButtonElement>('btn-follow-history-clear-all').addEventListener('click', (e) => {
    void handleClearFollowHistory(undefined, e);
  });
  el<HTMLButtonElement>('btn-clear-follow-history-all').addEventListener('click', (e) => {
    void handleClearFollowHistory(undefined, e);
  });

  // Confirm modal
  el<HTMLButtonElement>('btn-confirm-ok').addEventListener('click', () => void resolveConfirmDialog(true));
  el<HTMLButtonElement>('btn-confirm-cancel').addEventListener('click', () => void resolveConfirmDialog(false));
  el<HTMLButtonElement>('btn-close-confirm').addEventListener('click', () => void resolveConfirmDialog(false));
  el<HTMLDivElement>('confirm-modal').addEventListener('click', (e) => {
    if (e.target === el('confirm-modal')) {
      void resolveConfirmDialog(false);
    }
  });

  // Settings modal
  el<HTMLButtonElement>('btn-close-settings').addEventListener('click', () => void closeSettingsModal());
  el<HTMLDivElement>('settings-modal').addEventListener('click', (e) => {
    if (e.target === el('settings-modal')) {
      void closeSettingsModal();
    }
  });
  el<HTMLDivElement>('gesture-modal').addEventListener('click', (e) => {
    if (e.target === el('gesture-modal')) {
      void closeGestureModal();
    }
  });
  el<HTMLInputElement>('setting-sidebar-width').addEventListener('input', (e) => {
    const val = (e.target as HTMLInputElement).value;
    el<HTMLSpanElement>('setting-sidebar-width-val').textContent = val;
  });
  el<HTMLInputElement>('setting-bottom-inset').addEventListener('input', (e) => {
    const val = (e.target as HTMLInputElement).value;
    el<HTMLSpanElement>('setting-bottom-inset-val').textContent = val;
  });
  el<HTMLButtonElement>('btn-save-settings').addEventListener('click', async () => {
    await omniApi.updateSettings({
      theme: el<HTMLSelectElement>('setting-theme').value as 'dark' | 'light',
      minimizeToTray: el<HTMLInputElement>('setting-minimize-tray').checked,
      sidebarWidth: Number(el<HTMLInputElement>('setting-sidebar-width').value),
      viewportBottomInset: Number(el<HTMLInputElement>('setting-bottom-inset').value),
      shareFollowHistoryAcrossAccounts: el<HTMLInputElement>('setting-share-follow-history').checked
    });
    await closeSettingsModal();
    showToast('アプリ設定を保存しました');
  });

  // Account condition filter (F/FW)
  el<HTMLButtonElement>('btn-account-filter').addEventListener('click', () =>
    void openAccountFilterModal()
  );
  el<HTMLButtonElement>('btn-account-filter').addEventListener('contextmenu', (e) => {
    e.preventDefault();
    void quickToggleAccountFilter();
  });
  el<HTMLButtonElement>('btn-collapsed-account-filter').addEventListener('click', () =>
    void openAccountFilterModal()
  );
  el<HTMLButtonElement>('btn-collapsed-account-filter').addEventListener('contextmenu', (e) => {
    e.preventDefault();
    void quickToggleAccountFilter();
  });
  el<HTMLButtonElement>('btn-bottom-af-toggle').addEventListener('click', () =>
    void quickToggleAccountFilter()
  );
  el<HTMLButtonElement>('btn-bottom-af-open').addEventListener('click', () =>
    void openAccountFilterModal()
  );
  el<HTMLButtonElement>('btn-close-account-filter').addEventListener('click', () =>
    void closeAccountFilterModal()
  );
  el<HTMLButtonElement>('btn-af-cancel').addEventListener('click', () =>
    void closeAccountFilterModal()
  );
  el<HTMLDivElement>('account-filter-modal').addEventListener('click', (e) => {
    if (e.target === el('account-filter-modal')) {
      void closeAccountFilterModal();
    }
  });
  el<HTMLButtonElement>('btn-af-save').addEventListener('click', () =>
    void saveAccountFilterModal()
  );
  el<HTMLButtonElement>('btn-af-clear').addEventListener('click', () =>
    void clearAccountFilterSettings()
  );
  for (const id of [
    'af-min-following',
    'af-max-following',
    'af-min-followers',
    'af-max-followers',
    'af-min-oneway-hours',
    'af-max-oneway-hours'
  ]) {
    el<HTMLInputElement>(id).addEventListener('keydown', (e) => {
      if (e.key === 'Enter') {
        e.preventDefault();
        void saveAccountFilterModal();
      }
    });
  }
  for (const id of ['af-min-oneway-hours', 'af-max-oneway-hours']) {
    el<HTMLInputElement>(id).addEventListener('input', () => {
      syncAccountFilterOnewayChips();
    });
  }
  document.querySelectorAll<HTMLButtonElement>('[data-af-oneway-hours]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const h = Number(btn.dataset.afOnewayHours);
      if (!Number.isFinite(h) || h < 0) return;
      const minEl = el<HTMLInputElement>('af-min-oneway-hours');
      const maxEl = el<HTMLInputElement>('af-max-oneway-hours');
      const curMin = parseOptionalCountInput(minEl.value, 100_000);
      const curMax = parseOptionalCountInput(maxEl.value, 100_000);
      if (curMin === h && curMax == null) {
        minEl.value = '';
        maxEl.value = '';
      } else {
        minEl.value = String(h);
        maxEl.value = '';
        el<HTMLInputElement>('af-enabled').checked = true;
      }
      syncAccountFilterOnewayChips();
    });
  });

  // Bottom viewport margin quick adjust & Jev category filter
  el<HTMLButtonElement>('btn-bottom-inset-dec').addEventListener('click', () =>
    void adjustBottomInset(-12)
  );
  el<HTMLButtonElement>('btn-bottom-inset-inc').addEventListener('click', () =>
    void adjustBottomInset(12)
  );
  el<HTMLButtonElement>('btn-jev-filter').addEventListener('click', () => void openJevModal());
  el<HTMLButtonElement>('btn-jev-filter').addEventListener('contextmenu', (e) => {
    e.preventDefault();
    void quickToggleJevFilter();
  });
  el<HTMLButtonElement>('btn-collapsed-jev').addEventListener('click', () => void openJevModal());
  el<HTMLButtonElement>('btn-collapsed-jev').addEventListener('contextmenu', (e) => {
    e.preventDefault();
    void quickToggleJevFilter();
  });
  el<HTMLButtonElement>('btn-bottom-jev-toggle').addEventListener('click', () =>
    void quickToggleJevFilter()
  );
  el<HTMLButtonElement>('btn-bottom-jev-open').addEventListener('click', () => void openJevModal());
  el<HTMLButtonElement>('btn-bottom-jev-error-dismiss').addEventListener('click', async () => {
    state.jev = await omniApi.clearJevError();
    renderJevUi();
  });

  el<HTMLButtonElement>('btn-close-jev').addEventListener('click', () => void closeJevModal());
  el<HTMLButtonElement>('btn-jev-cancel').addEventListener('click', () => void closeJevModal());
  el<HTMLDivElement>('jev-modal').addEventListener('click', (e) => {
    if (e.target === el('jev-modal')) {
      void closeJevModal();
    }
  });
  el<HTMLInputElement>('jev-category-input').addEventListener('input', (e) => {
    renderJevCategoryChips((e.target as HTMLInputElement).value);
  });
  el<HTMLInputElement>('jev-category-input').addEventListener('keydown', (e) => {
    if (e.key === 'Enter') {
      e.preventDefault();
      void saveJevModal();
    }
  });
  el<HTMLButtonElement>('btn-jev-toggle-key').addEventListener('click', () => {
    const input = el<HTMLInputElement>('jev-api-key');
    const showing = input.type === 'text';
    input.type = showing ? 'password' : 'text';
    el<HTMLButtonElement>('btn-jev-toggle-key').textContent = showing ? '表示' : '隠す';
  });
  el<HTMLInputElement>('jev-threshold').addEventListener('input', (e) => {
    updateJevThresholdLabel(Number((e.target as HTMLInputElement).value) || 55);
  });
  el<HTMLButtonElement>('btn-jev-save').addEventListener('click', () => void saveJevModal());
  el<HTMLButtonElement>('btn-jev-test').addEventListener('click', async () => {
    const btn = el<HTMLButtonElement>('btn-jev-test');
    const resultEl = el<HTMLDivElement>('jev-test-result');
    const key = el<HTMLInputElement>('jev-api-key').value.trim();
    const cat = el<HTMLInputElement>('jev-category-input').value.trim() || '女の子';
    btn.disabled = true;
    btn.textContent = 'テスト中…';
    resultEl.classList.add('hidden');
    try {
      const res = await omniApi.testJevConnection(key, cat);
      resultEl.textContent = res.message;
      resultEl.classList.remove('hidden', 'ok', 'err');
      resultEl.classList.add(res.ok ? 'ok' : 'err');
    } finally {
      btn.disabled = false;
      btn.textContent = '接続テスト';
    }
  });
  el<HTMLButtonElement>('btn-jev-clear-cache').addEventListener('click', async () => {
    state.jev = await omniApi.clearJevCache();
    renderJevUi();
    showToast('Jev 判定キャッシュを消去しました');
  });
  el<HTMLButtonElement>('btn-jev-reset-usage').addEventListener('click', async () => {
    state.jev = await omniApi.resetJevUsage();
    renderJevUi();
    showToast('Jev 利用費用カウンタをリセットしました');
  });

  // Global keyboard shortcuts inside shell UI
  window.addEventListener('keydown', (e) => {
    if (gestureModal?.handleKeyDown(e)) {
      return;
    }

    if (e.key === 'Escape') {
      if (!el('confirm-modal').classList.contains('hidden')) {
        void resolveConfirmDialog(false);
      } else if (!el('header-add-modal').classList.contains('hidden')) {
        void closeHeaderAddModal();
      } else if (!el('archived-pick-modal').classList.contains('hidden')) {
        void closeArchivedPickModal();
      } else if (!el('account-filter-modal').classList.contains('hidden')) {
        void closeAccountFilterModal();
      } else if (!el('jev-modal').classList.contains('hidden')) {
        void closeJevModal();
      } else if (!el('follow-modal').classList.contains('hidden')) {
        void closeFollowModal();
      } else if (!el('edit-modal').classList.contains('hidden')) {
        void closeEditModal();
      } else if (!el('catalog-modal').classList.contains('hidden')) {
        void closeCatalogModal();
      } else if (!el('settings-modal').classList.contains('hidden')) {
        void closeSettingsModal();
      }
      return;
    }

    const ctrl = e.ctrlKey || e.metaKey;
    if (!ctrl) return;
    const key = e.key.toLowerCase();

    // モーダル表示中は Ctrl+K（カタログ開閉）以外のグローバルショートカットを抑止
    if (isAnyModalOpen()) {
      if (!e.shiftKey && !e.altKey && key === 'k' && !el('catalog-modal').classList.contains('hidden')) {
        e.preventDefault();
        void closeCatalogModal();
      }
      return;
    }

    // Ctrl + Alt + 1..9 -> ヘッダーのアカウント切替（全SNS横断 or 同一SNS内）
    if (!e.shiftKey && e.altKey && /^[1-9]$/.test(key)) {
      e.preventDefault();
      const idx = Number(key) - 1;
      const list = isHeaderAllAccountsScope()
        ? (state.config?.instances ?? [])
        : (getActiveGroup()?.accounts ?? []);
      const target = list[idx];
      if (target) {
        void omniApi.activateTab(target.instanceId);
      }
      return;
    }

    // Ctrl + Alt + ArrowLeft / ArrowRight -> ヘッダーの前/次アカウント切替
    if (!e.shiftKey && e.altKey && (e.key === 'ArrowLeft' || e.key === 'ArrowRight')) {
      e.preventDefault();
      const active = getActiveInstance();
      const list = isHeaderAllAccountsScope()
        ? (state.config?.instances ?? [])
        : (getActiveGroup()?.accounts ?? []);
      if (active && list.length >= 2) {
        const curIdx = list.findIndex((a) => a.instanceId === active.instanceId);
        const delta = e.key === 'ArrowLeft' ? -1 : 1;
        const nextIdx = (curIdx + delta + list.length) % list.length;
        void omniApi.activateTab(list[nextIdx].instanceId);
      }
      return;
    }

    if (e.shiftKey && !e.altKey && key === 't') {
      e.preventDefault();
      void omniApi.restoreClosedTab().then(showToast).catch((err) => showToast(String(err)));
      return;
    }

    if (!e.shiftKey && !e.altKey && key === 't') {
      e.preventDefault();
      const active = getActiveInstance();
      if (active) void omniApi.createSubTab(active.instanceId);
      return;
    }

    if (!e.shiftKey && !e.altKey && key === 'w') {
      e.preventDefault();
      if (state.gmailOpen) {
        void omniApi.toggleGmail(false);
        return;
      }
      const active = getActiveInstance();
      const rt = active ? state.runtimeMap.get(active.instanceId) : undefined;
      if (active && rt?.activeTabId) {
        void omniApi.closeSubTab(active.instanceId, rt.activeTabId).then((msg) => {
          if (msg) showToast(msg);
        });
      }
      return;
    }

    if (!e.altKey && key === 'tab') {
      e.preventDefault();
      const active = getActiveInstance();
      const rt = active ? state.runtimeMap.get(active.instanceId) : undefined;
      if (active && rt && rt.tabs.length >= 2) {
        const curIdx = rt.tabs.findIndex((t) => t.tabId === rt.activeTabId);
        const delta = e.shiftKey ? -1 : 1;
        const nextIdx = (curIdx + delta + rt.tabs.length) % rt.tabs.length;
        void omniApi.activateSubTab(active.instanceId, rt.tabs[nextIdx].tabId);
      }
      return;
    }

    if (!e.shiftKey && !e.altKey && key === 'l') {
      e.preventDefault();
      void focusAddressBar();
      return;
    }

    const activeEl = document.activeElement;
    const isTypingInput =
      activeEl instanceof HTMLInputElement ||
      activeEl instanceof HTMLTextAreaElement ||
      activeEl instanceof HTMLSelectElement;

    if (!isTypingInput && !e.altKey) {
      if (e.code === 'Minus' || e.code === 'NumpadSubtract' || key === '-' || key === '_') {
        e.preventDefault();
        void runActiveAction('zoom-out');
        return;
      }
      if (key === '+' || key === '=' || key === ';' || e.code === 'Equal' || e.code === 'NumpadAdd') {
        e.preventDefault();
        void runActiveAction('zoom-in');
        return;
      }
      if (!e.shiftKey && (key === '0' || e.code === 'Digit0' || e.code === 'Numpad0')) {
        e.preventDefault();
        void runActiveAction('zoom-reset');
        return;
      }
    }

    if (!e.shiftKey && !e.altKey && key === 'k') {
      e.preventDefault();
      if (el('catalog-modal').classList.contains('hidden')) {
        void openCatalogModal();
      } else {
        void closeCatalogModal();
      }
      return;
    }

    if (!e.shiftKey && !e.altKey && /^[1-9]$/.test(key)) {
      e.preventDefault();
      const idx = Number(key) - 1;
      const visibleGroups = getVisibleServiceGroups();
      if (visibleGroups[idx]) {
        void activateGroup(visibleGroups[idx]);
      }
    }
  });
}

async function bootstrap(): Promise<void> {
  gestureModal = new GestureBoardModal({
    onToast: showToast,
    onCloseRequested: closeGestureModal
  });
  bindEvents();

  omniApi.onStateUpdated((payload) => {
    state.config = payload.config;
    state.closedTabsCount = payload.closedTabsCount ?? 0;
    state.gmailOpen = Boolean(payload.gmailOpen);
    state.gmailRuntime = payload.gmailRuntime ?? null;
    if (payload.accountFilterLive) {
      state.accountFilterLive = payload.accountFilterLive;
    }
    state.runtimeMap = new Map(payload.runtimeStates.map((rt) => [rt.instanceId, rt]));
    renderAll();
  });

  omniApi.onRuntimeUpdated((rt) => {
    state.runtimeMap.set(rt.instanceId, rt);
    renderSidebar();
    renderAccountBar();
    if (rt.instanceId === state.config?.settings.activeInstanceId) {
      renderToolbarAndViewport();
      renderTabBar();
    }
  });

  omniApi.onJevUpdated((snap) => {
    state.jev = snap;
    renderJevUi();
  });

  omniApi.onAccountFilterUpdated((live) => {
    state.accountFilterLive = live;
    renderAccountFilterUi();
  });

  omniApi.onShortcut((payload) => {
    if (payload.action === 'open-catalog') {
      void openCatalogModal();
    } else if (payload.action === 'open-gesture-settings') {
      void openGestureModal();
    } else if (payload.action === 'focus-address-bar') {
      void focusAddressBar();
    } else if (payload.action === 'switch-tab' && typeof payload.payload === 'number') {
      const visibleGroups = getVisibleServiceGroups();
      const target = visibleGroups[payload.payload];
      if (target) {
        void activateGroup(target);
      }
    }
  });

  const data = await omniApi.getBootstrap();
  state.config = data.config;
  state.catalog = data.catalog;
  state.categories = data.categories;
  state.closedTabsCount = data.closedTabsCount ?? 0;
  state.gmailOpen = Boolean(data.gmailOpen);
  state.gmailRuntime = data.gmailRuntime ?? null;
  if (data.accountFilterLive) {
    state.accountFilterLive = data.accountFilterLive;
  }
  state.runtimeMap = new Map(data.runtimeStates.map((rt) => [rt.instanceId, rt]));
  state.jev = await omniApi.getJevState().catch(() => null);

  el<HTMLSpanElement>('app-version').textContent = `v${data.appVersion} · Windows`;

  renderAll();
}

void bootstrap();

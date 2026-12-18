// @vitest-environment jsdom
import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { MemoryRouter, Route, Routes } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { SiteTreePage } from '../SiteTreePage'
import { SiteSettingsDialog } from '@/components/sites/SiteSettingsDialog'
import type {
  Site,
  SiteDetail,
  SiteTreeSite,
  VirtualSite,
} from '@/api/types'

const apiMocks = vi.hoisted(() => ({
  getSiteTree: vi.fn(),
  getSite: vi.fn(),
  listPools: vi.fn(),
  updateSite: vi.fn(),
  getVsite: vi.fn(),
  updateVsite: vi.fn(),
}))

const toastMocks = vi.hoisted(() => ({
  success: vi.fn(),
  error: vi.fn(),
  warning: vi.fn(),
  info: vi.fn(),
}))

vi.mock('react-i18next', async (importOriginal) => {
  const actual = await importOriginal<typeof import('react-i18next')>()
  const zhMod = await import('@/i18n/locales/zh/common.json')
  const zh = (zhMod as { default?: unknown }).default ?? zhMod
  const lookup = (key: string): string => {
    let cur: unknown = zh
    for (const part of key.split('.')) {
      if (cur && typeof cur === 'object' && part in (cur as Record<string, unknown>)) {
        cur = (cur as Record<string, unknown>)[part]
      } else {
        return key
      }
    }
    return typeof cur === 'string' ? cur : key
  }
  const t = (key: string, opts?: Record<string, unknown>): string => {
    let text = lookup(key)
    if (opts) {
      for (const [name, value] of Object.entries(opts)) {
        text = text.replaceAll(`{{${name}}}`, String(value))
      }
    }
    return text
  }
  return { ...actual, useTranslation: () => ({ t, i18n: { language: 'zh' } }) }
})

vi.mock('@/components/ui/Toast', () => ({ useToast: () => toastMocks }))

vi.mock('@/hooks', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/hooks')>()
  return { ...actual, useCanWrite: () => true }
})

vi.mock('@/api/sites', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/api/sites')>()
  return {
    ...actual,
    sitesApi: {
      ...actual.sitesApi,
      getSiteTree: apiMocks.getSiteTree,
      get: apiMocks.getSite,
      listPools: apiMocks.listPools,
      update: apiMocks.updateSite,
    },
  }
})

vi.mock('@/api/virtualSites', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/api/virtualSites')>()
  return {
    ...actual,
    virtualSitesApi: {
      ...actual.virtualSitesApi,
      get: apiMocks.getVsite,
      update: apiMocks.updateVsite,
    },
  }
})

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const SITE_A = '11111111-1111-1111-1111-111111111111'
const SITE_SYS = '22222222-2222-2222-2222-222222222222'
const V1 = '33333333-3333-3333-3333-333333333333'
const V2 = '44444444-4444-4444-4444-444444444444'
const V3 = '55555555-5555-5555-5555-555555555555'
const P1 = '66666666-6666-6666-6666-666666666666'
const P2 = '77777777-7777-7777-7777-777777777777'
const PORT1 = '88888888-8888-8888-8888-888888888888'
const PORT2 = '99999999-9999-9999-9999-999999999999'
const PORT3 = 'aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa'

function treeSites(): SiteTreeSite[] {
  return [
    {
      id: SITE_A,
      name: '门户站点',
      status: 'active',
      is_system: false,
      listener_state: 'synced',
      ports: [
        { id: PORT1, listen_addr: '0.0.0.0', listen_port: 8080, protocol: 'http' },
        { id: PORT2, listen_addr: '0.0.0.0', listen_port: 8443, protocol: 'https' },
      ],
      virtual_sites: [
        {
          id: V1,
          name: '官网-主站',
          priority: 100,
          enabled: true,
          is_default: false,
          hosts: [{ type: 'exact', value: 'www.lan.test' }],
          default_pool_id: P1,
          route_count: 2,
        },
        {
          id: V2,
          name: 'fallback',
          priority: 0,
          enabled: false,
          is_default: true,
          hosts: [],
          default_pool_id: null,
          route_count: 0,
        },
      ],
    },
    {
      id: SITE_SYS,
      name: '默认 HTTP',
      status: 'active',
      is_system: true,
      listener_state: 'pending',
      ports: [{ id: PORT3, listen_addr: '0.0.0.0', listen_port: 80, protocol: 'http' }],
      virtual_sites: [
        {
          id: V3,
          name: 'api',
          priority: 120,
          enabled: true,
          is_default: false,
          hosts: [{ type: 'wildcard', value: '*.api.test' }],
          default_pool_id: P2,
          route_count: 1,
        },
      ],
    },
  ]
}

function siteDetail(isSystem: boolean): SiteDetail {
  const site: Site = {
    id: isSystem ? SITE_SYS : SITE_A,
    name: isSystem ? '默认 HTTP' : '门户站点',
    domain: '',
    alternate_domains: [],
    forwarded_headers: 'append',
    target_tags: [],
    status: 'active',
    plan: 'free',
    cache_quota_mb: 0,
    trust_proxy_headers: false,
    trusted_header: 'x-forwarded-for',
    trust_last_hop: false,
    trusted_proxy_ranges: [],
    trusted_proxy_group_ids: [],
    origin_verify_cert: null,
    downstream_timeout_secs: 60,
    response_replace: null,
    user_id: 'u1',
    created_at: '2026-12-18T00:00:00Z',
    updated_at: '2026-12-18T00:00:00Z',
    listen_addr: '0.0.0.0',
    listen_port: isSystem ? 80 : 8080,
    protocol: 'http',
    is_system: isSystem,
    unmatched_action: 'not_found',
    custom_response: {},
    static_site: {},
    socket_opts: {},
    ip_acl_default: 'allow',
    virtual_site_count: isSystem ? 1 : 2,
    listener_state: isSystem ? 'pending' : 'synced',
    ports: isSystem
      ? [{ id: PORT3, listen_addr: '0.0.0.0', listen_port: 80, protocol: 'http', socket_opts: {} }]
      : [
          {
            id: PORT1,
            listen_addr: '0.0.0.0',
            listen_port: 8080,
            protocol: 'http',
            socket_opts: { reuseport: true, backlog: 1024, fastopen: 0 },
          },
          {
            id: PORT2,
            listen_addr: '0.0.0.0',
            listen_port: 8443,
            protocol: 'https',
            socket_opts: {},
          },
        ],
  }
  return {
    site,
    upstreams: [],
    ssl: null,
    rule_count: 0,
    rule_group_count: 0,
    rate_limit_count: 0,
    cache_rule_count: 0,
  }
}

function vsiteDetail(): VirtualSite {
  return {
    id: V1,
    site_id: SITE_A,
    name: '官网-主站',
    remark: '主站',
    enabled: true,
    priority: 100,
    is_default: false,
    hosts: [{ type: 'exact', value: 'www.lan.test' }],
    match_headers: [{ name: 'x-tenant', op: 'equals', value: 'b', case_sensitive: false }],
    match_query: [],
    match_cookies: [],
    match_methods: ['POST'],
    match_ip_ranges: ['10.0.0.0/8'],
    default_pool_id: P1,
    static_site: { enabled: true, index_html: '<p>hi</p>', status_code: 200 },
    settings: { foo: 'bar' },
    route_count: 2,
  }
}

let container: HTMLDivElement
let root: ReturnType<typeof createRoot>

beforeEach(() => {
  vi.clearAllMocks()
  apiMocks.getSiteTree.mockResolvedValue({ sites: treeSites() })
  apiMocks.getSite.mockImplementation(async (id: string) =>
    siteDetail(id === SITE_SYS),
  )
  apiMocks.listPools.mockImplementation(async (siteId: string) =>
    siteId === SITE_A
      ? [
          { id: P1, name: '主池', site_id: SITE_A },
          { id: P2, name: '备用池', site_id: SITE_A },
        ]
      : [],
  )
  apiMocks.updateSite.mockImplementation(async (_id: string, data: Record<string, unknown>) => ({
    ...siteDetail(false).site,
    ...data,
  }))
  apiMocks.getVsite.mockResolvedValue(vsiteDetail())
  apiMocks.updateVsite.mockImplementation(async () => vsiteDetail())

  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
})

afterEach(() => {
  act(() => root.unmount())
  container.remove()
  document.body.innerHTML = ''
})

async function flush(ms = 40) {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, ms))
  })
}

async function renderAt(path: string, pattern: string, element: React.ReactNode) {
  const client = new QueryClient({
    defaultOptions: {
      queries: { retry: false, staleTime: Infinity },
      mutations: { retry: false },
    },
  })
  await act(async () => {
    root.render(
      <QueryClientProvider client={client}>
        <MemoryRouter initialEntries={[path]}>
          <Routes>
            <Route path={pattern} element={element} />
          </Routes>
        </MemoryRouter>
      </QueryClientProvider>,
    )
  })
  await flush(50)
}

async function click(el: Element | null) {
  expect(el).not.toBeNull()
  await act(async () => {
    ;(el as HTMLElement).click()
  })
  await flush(60)
}

async function setInputValue(input: HTMLInputElement | null, value: string) {
  expect(input).not.toBeNull()
  const setter = Object.getOwnPropertyDescriptor(
    window.HTMLInputElement.prototype,
    'value',
  )?.set
  await act(async () => {
    setter?.call(input, value)
    input!.dispatchEvent(new Event('input', { bubbles: true }))
  })
  await flush(20)
}

function buttonByText(rootEl: ParentNode, text: string): HTMLButtonElement | null {
  return (
    Array.from(rootEl.querySelectorAll('button')).find(
      (button) => button.textContent?.trim() === text,
    ) ?? null
  )
}

function switchByLabel(rootEl: ParentNode, label: string): HTMLButtonElement | null {
  return (
    Array.from(rootEl.querySelectorAll<HTMLButtonElement>('button[role="switch"]')).find(
      (button) =>
        button.getAttribute('aria-label') === label ||
        (button.parentElement?.textContent ?? '').includes(label),
    ) ?? null
  )
}

function dialog(): HTMLElement {
  const el = document.querySelector<HTMLElement>('[role="dialog"]')
  expect(el).not.toBeNull()
  return el as HTMLElement
}

describe('site tree UI', () => {
  it('renders sites, multiple ports, protocols, virtual sites, pool names and counts', async () => {
    await renderAt('/site-tree', '/site-tree', <SiteTreePage />)
    const text = document.body.textContent ?? ''
    expect(text).toContain('站点树')
    expect(text).toContain('本机监听')
    expect(text).toContain('站点 2')
    expect(text).toContain('端口 3')
    expect(text).toContain('虚拟站点 3')
    expect(text).toContain('门户站点')
    expect(text).toContain('0.0.0.0:8080')
    expect(text).toContain('0.0.0.0:8443')
    expect(text).toContain('HTTP')
    expect(text).toContain('HTTPS')
    expect(text).toContain('官网-主站')
    expect(text).toContain('exact: www.lan.test')
    expect(text).toContain('主池')
    expect(text).toContain('默认兜底')
    expect(text).toContain('已停用')
    expect(text).toContain('系统')
    expect(document.querySelector('button[aria-label="编辑站点 门户站点"]')).not.toBeNull()
    expect(document.querySelector('button[aria-label="编辑虚拟站点 官网-主站"]')).not.toBeNull()
  })

  it('filters by search, auto-expands matched parents and reports match counts', async () => {
    await renderAt('/site-tree', '/site-tree', <SiteTreePage />)
    await click(document.querySelector('button[aria-label="折叠站点 门户站点"]'))
    expect(document.body.textContent).not.toContain('官网-主站')

    const search = document.querySelector<HTMLInputElement>(
      'input[aria-label="搜索站点树"]',
    )
    await setInputValue(search, 'www.lan')
    expect(document.body.textContent).toContain('官网-主站')
    expect(document.body.textContent).toContain('命中 1 个站点 · 1 个虚拟站点')
    expect(document.body.textContent).not.toContain('默认 HTTP')

    await setInputValue(search, '9999')
    expect(document.body.textContent).toContain('没有匹配的站点或虚拟站点')
  })

  it('opens site settings from the edit icon, saves name/status/ports and refreshes the tree', async () => {
    await renderAt('/site-tree', '/site-tree', <SiteTreePage />)
    expect(apiMocks.getSiteTree).toHaveBeenCalledTimes(1)

    await click(document.querySelector('button[aria-label="编辑站点 门户站点"]'))
    await flush(60)
    const dlg = dialog()
    expect(dlg.textContent).toContain('站点设置')

    const nameInput = Array.from(dlg.querySelectorAll('input')).find(
      (input) => (input as HTMLInputElement).value === '门户站点' && input.type !== 'radio',
    ) as HTMLInputElement | undefined
    expect(nameInput).toBeTruthy()
    await setInputValue(nameInput ?? null, '门户站点-新')

    const radios = Array.from(dlg.querySelectorAll<HTMLInputElement>('input[type="radio"]'))
    expect(radios.length).toBeGreaterThanOrEqual(4)
    expect(radios.some((r) => r.checked)).toBe(true)

    await click(buttonByText(dlg, '添加端口'))
    const portInputs = Array.from(dlg.querySelectorAll<HTMLInputElement>('input[placeholder="8080"]'))
    expect(portInputs.length).toBe(3)
    await setInputValue(portInputs[2], '9090')

    await click(buttonByText(dlg, '保存'))
    await flush(80)

    expect(apiMocks.updateSite).toHaveBeenCalledTimes(1)
    const [calledId, payload] = apiMocks.updateSite.mock.calls[0] as [
      string,
      {
        name: string
        status: string
        ports: Array<Record<string, unknown>>
      },
    ]
    expect(calledId).toBe(SITE_A)
    expect(payload.name).toBe('门户站点-新')
    expect(payload.status).toBe('active')
    expect(payload.ports).toHaveLength(3)
    expect(payload.ports[0]).toMatchObject({
      id: PORT1,
      listen_addr: '0.0.0.0',
      listen_port: 8080,
      protocol: 'http',
      socket_opts: expect.objectContaining({ reuseport: true, backlog: 1024 }),
    })
    expect(payload.ports[1]).toMatchObject({
      id: PORT2,
      listen_addr: '0.0.0.0',
      listen_port: 8443,
      protocol: 'https',
    })
    expect(payload.ports[2]).toMatchObject({
      listen_addr: '0.0.0.0',
      listen_port: 9090,
      protocol: 'http',
    })
    expect('id' in payload.ports[2]).toBe(false)
    expect(toastMocks.success).toHaveBeenCalled()
    expect(apiMocks.getSiteTree.mock.calls.length).toBeGreaterThanOrEqual(2)
  })

  it('keeps system-site ports read-only and omits ports from the update payload', async () => {
    await renderAt('/site-tree', '/site-tree', <SiteTreePage />)
    await click(document.querySelector('button[aria-label="编辑站点 默认 HTTP"]'))
    await flush(60)
    const dlg = dialog()
    expect(dlg.textContent).toContain('系统站点端口只读')
    expect(buttonByText(dlg, '添加端口')).toBeNull()
    const addrInput = dlg.querySelector<HTMLInputElement>('input[value="0.0.0.0"]')
    expect(addrInput?.disabled).toBe(true)
    const portInput = dlg.querySelector<HTMLInputElement>('input[value="80"]')
    expect(portInput?.disabled).toBe(true)

    await click(buttonByText(dlg, '保存'))
    await flush(60)
    expect(apiMocks.updateSite).toHaveBeenCalledTimes(1)
    const [, payload] = apiMocks.updateSite.mock.calls[0] as [string, Record<string, unknown>]
    expect(payload).toMatchObject({ name: '默认 HTTP', status: 'active' })
    expect('ports' in payload).toBe(false)
  })

  it('opens virtual site settings, saves the full payload and refreshes the tree', async () => {
    await renderAt('/site-tree', '/site-tree', <SiteTreePage />)
    await click(document.querySelector('button[aria-label="编辑虚拟站点 官网-主站"]'))
    await flush(80)
    const dlg = dialog()
    expect(dlg.textContent).toContain('虚拟站点设置')

    const nameInput = Array.from(dlg.querySelectorAll('input')).find(
      (input) => (input as HTMLInputElement).value === '官网-主站',
    ) as HTMLInputElement | undefined
    expect(nameInput).toBeTruthy()
    expect(
      Array.from(dlg.querySelectorAll('input')).some(
        (input) => (input as HTMLInputElement).value === 'www.lan.test',
      ),
    ).toBe(true)
    expect(
      Array.from(dlg.querySelectorAll('input')).some(
        (input) => (input as HTMLInputElement).value === 'x-tenant',
      ),
    ).toBe(true)
    expect(dlg.textContent).toContain('主池')

    await setInputValue(nameInput ?? null, '官网-新')
    await click(buttonByText(dlg, '保存'))
    await flush(80)

    expect(apiMocks.updateVsite).toHaveBeenCalledTimes(1)
    const [siteId, vsiteId, payload] = apiMocks.updateVsite.mock.calls[0] as [
      string,
      string,
      Record<string, unknown>,
    ]
    expect(siteId).toBe(SITE_A)
    expect(vsiteId).toBe(V1)
    expect(payload).toMatchObject({
      name: '官网-新',
      remark: '主站',
      enabled: true,
      priority: 100,
      is_default: false,
      hosts: [{ type: 'exact', value: 'www.lan.test' }],
      match_headers: [
        { name: 'x-tenant', op: 'equals', value: 'b', case_sensitive: false },
      ],
      match_query: [],
      match_cookies: [],
      match_methods: ['POST'],
      match_ip_ranges: ['10.0.0.0/8'],
      default_pool_id: P1,
      static_site: { enabled: true, index_html: '<p>hi</p>', status_code: 200 },
      settings: { foo: 'bar' },
    })
    expect(toastMocks.success).toHaveBeenCalled()
    expect(apiMocks.getSiteTree.mock.calls.length).toBeGreaterThanOrEqual(2)
  })

  it('shows revised advanced socket options without unsupported wording and resets defaults', async () => {
    await renderAt(
      '/',
      '/',
      <SiteSettingsDialog open siteId={SITE_A} onClose={() => {}} onSaved={() => {}} />,
    )
    await flush(60)
    const dlg = dialog()
    const text = dlg.textContent ?? ''
    expect(text).toContain('高级 socket 参数')
    expect(text).not.toMatch(/backlog|deferred|PROXY protocol|accept filter/i)
    expect(text).not.toContain('暂不支持')
    expect(text).not.toContain('暂未生效')
    expect(text).not.toContain('仅保存配置')
    expect(text).not.toContain('仅 IPv6')

    // rcvbuf/sndbuf: empty input + default placeholder, never "0"
    const bufInputs = Array.from(dlg.querySelectorAll<HTMLInputElement>('input[placeholder="212992"]'))
    expect(bufInputs.length).toBeGreaterThanOrEqual(2)
    expect(bufInputs[0].value).toBe('')
    expect(text).toContain('默认值：212992 字节（系统默认）')

    // TCP Fast Open: switch reveals queue length defaulting to 4096
    const fastopenSwitch = switchByLabel(dlg, 'TCP Fast Open')
    expect(fastopenSwitch?.getAttribute('aria-checked')).toBe('false')
    await click(fastopenSwitch)
    const queueInput = dlg.querySelector<HTMLInputElement>('input[placeholder="4096"]')
    expect(queueInput?.value).toBe('4096')

    // Reset defaults turns everything off again
    await click(buttonByText(dlg, '恢复默认'))
    expect(switchByLabel(dlg, 'TCP Fast Open')?.getAttribute('aria-checked')).toBe('false')
    expect(dlg.querySelector('input[placeholder="4096"]')).toBeNull()

    // TCP Keepalive: switch shows defaults 7200 / 75 / 9
    const keepaliveSwitch = switchByLabel(dlg, 'TCP Keepalive')
    await click(keepaliveSwitch)
    expect(
      dlg.querySelector<HTMLInputElement>('input[placeholder="7200"]')?.value,
    ).toBe('7200')
    expect(
      dlg.querySelector<HTMLInputElement>('input[placeholder="75"]')?.value,
    ).toBe('75')
    expect(
      dlg.querySelector<HTMLInputElement>('input[placeholder="9"]')?.value,
    ).toBe('9')

    // IPv6-only only appears for an IPv6 bind address
    const addrInput = dlg.querySelector<HTMLInputElement>('input[value="0.0.0.0"]')
    await setInputValue(addrInput, '::')
    expect(dlg.textContent).toContain('仅 IPv6')
  })

  it('shows an empty state with a create-site action when no sites exist', async () => {
    apiMocks.getSiteTree.mockResolvedValue({ sites: [] })
    await renderAt('/site-tree', '/site-tree', <SiteTreePage />)
    expect(document.body.textContent).toContain('还没有站点')
    expect(buttonByText(document.body, '去新建站点')).not.toBeNull()
  })
})

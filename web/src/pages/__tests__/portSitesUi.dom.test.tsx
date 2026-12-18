// @vitest-environment jsdom
import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { MemoryRouter, Route, Routes } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { SitesListPage } from '../SitesListPage'
import { SiteSettingsPage } from '../sites/SiteSettingsPage'
import { VirtualSitesPage } from '../sites/virtual-sites/VirtualSitesPage'
import { VirtualSiteEditPage } from '../sites/virtual-sites/VirtualSiteEditPage'

vi.mock('react-i18next', async (importOriginal) => {
  const actual = await importOriginal<typeof import('react-i18next')>()
  return {
    ...actual,
    useTranslation: () => ({ t: (key: string) => key }),
  }
})

vi.mock('@/components/ui/Toast', () => ({
  useToast: () => ({ success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() }),
}))

vi.mock('@/hooks', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/hooks')>()
  return { ...actual, useCanWrite: () => true }
})

const SITE_ID = '11111111-1111-1111-1111-111111111111'
const VS_ID = '22222222-2222-2222-2222-222222222222'
const POOL_ID = '33333333-3333-3333-3333-333333333333'

const fakeSite = {
  id: SITE_ID,
  name: '业务入口',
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
  listen_port: 8080,
  protocol: 'http',
  ports: [
    {
      id: 'port-1',
      listen_addr: '0.0.0.0',
      listen_port: 8080,
      protocol: 'http',
      socket_opts: {},
      enabled: true,
      applied: true,
    },
    {
      id: 'port-2',
      listen_addr: '0.0.0.0',
      listen_port: 8443,
      protocol: 'https',
      socket_opts: {},
      enabled: true,
      applied: true,
    },
  ],
  is_system: false,
  unmatched_action: 'not_found',
  custom_response: {},
  static_site: {},
  socket_opts: { reuseport: true, backlog: 1024 },
  ip_acl_default: 'allow',
  virtual_site_count: 2,
  listener_state: 'synced',
  listener_generation: 'abc123',
}

const fakePool = {
  id: POOL_ID,
  site_id: SITE_ID,
  name: 'api-pool',
  lb_algorithm: 'round_robin',
  sni: null,
  verify_cert: null,
  pq_mode: 'inherit',
  last_kx_group: null,
  last_pq: null,
  last_probed_at: null,
  health_check_enabled: false,
  health_check_path: '/healthz',
  health_check_interval_seconds: 10,
  health_check_timeout_ms: 3000,
  health_check_unhealthy_threshold: 2,
  health_check_healthy_threshold: 1,
  address_family: 'auto',
  tunnel_id: null,
  is_default: true,
  created_at: '2026-12-18T00:00:00Z',
}

const fakeVsite = {
  id: VS_ID,
  site_id: SITE_ID,
  name: 'api',
  remark: 'API 后端',
  enabled: true,
  priority: 100,
  is_default: false,
  hosts: [{ type: 'exact', value: 'api.example.com' }],
  match_headers: [{ name: 'x-tenant', op: 'equals', value: 'b', case_sensitive: false }],
  match_query: [],
  match_cookies: [],
  match_methods: ['POST'],
  match_ip_ranges: [],
  default_pool_id: POOL_ID,
  static_site: {},
  settings: {},
  route_count: 1,
  created_at: '2026-12-18T00:00:00Z',
  updated_at: '2026-12-18T00:00:00Z',
}

vi.mock('@/api/sites', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/api/sites')>()
  return {
    ...actual,
    sitesApi: {
      ...actual.sitesApi,
      list: vi.fn(async () => ({ items: [fakeSite], total: 1, page: 1, page_size: 200 })),
      create: vi.fn(async (data: Record<string, unknown>) => ({
        ...fakeSite,
        ...data,
        id: '44444444-4444-4444-4444-444444444444',
        listener_state: 'pending',
      })),
      update: vi.fn(async (_id: string, data: Record<string, unknown>) => ({
        ...fakeSite,
        ...data,
      })),
      get: vi.fn(async () => ({
        site: fakeSite,
        upstreams: [],
        ssl: null,
        rule_count: 0,
        rule_group_count: 0,
        rate_limit_count: 0,
        cache_rule_count: 0,
      })),
      listPools: vi.fn(async () => [fakePool]),
      listUpstreams: vi.fn(async () => []),
      listRoutes: vi.fn(async () => []),
    },
  }
})

vi.mock('@/api/analytics', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/api/analytics')>()
  return {
    ...actual,
    analyticsApi: { ...actual.analyticsApi, sitesOverview: vi.fn(async () => ({ sites: [] })) },
  }
})

vi.mock('@/api/ipGroups', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/api/ipGroups')>()
  return {
    ...actual,
    ipGroupsApi: { ...actual.ipGroupsApi, list: vi.fn(async () => ({ items: [] })) },
  }
})

vi.mock('@/api/ipRules', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/api/ipRules')>()
  return {
    ...actual,
    ipRulesApi: {
      ...actual.ipRulesApi,
      list: vi.fn(async () => ({ items: [], total: 0, page: 1, page_size: 200 })),
    },
  }
})

vi.mock('@/api/virtualSites', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/api/virtualSites')>()
  return {
    ...actual,
    virtualSitesApi: {
      ...actual.virtualSitesApi,
      list: vi.fn(async () => ({ items: [fakeVsite] })),
      get: vi.fn(async () => fakeVsite),
      listRoutes: vi.fn(async () => []),
      getSsl: vi.fn(async () => null),
    },
  }
})

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let container: HTMLDivElement
let root: ReturnType<typeof createRoot>

beforeEach(() => {
  localStorage.clear()
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
})

afterEach(() => {
  act(() => root.unmount())
  container.remove()
  document.body.innerHTML = ''
})

async function renderAt(path: string, pattern: string, element: React.ReactNode) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, staleTime: Infinity } },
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
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 20))
  })
  return container
}

describe('port sites UI smoke render', () => {
  it('renders the sites list with multi-port chips, virtual-site count and apply state', async () => {
    const el = await renderAt('/sites', '/sites', <SitesListPage />)
    const text = el.textContent ?? ''
    expect(text).toContain('业务入口')
    expect(text).toContain('pages.portSites.listenPorts')
    expect(text).toContain('0.0.0.0:8080')
    expect(text).toContain('0.0.0.0:8443')
    expect(text).toContain('pages.portSites.protocolHttp')
    expect(text).toContain('pages.portSites.protocolHttps')
    expect(text).toContain('pages.sites.newSite')
    expect(text).not.toContain('pages.portSites.addPort')
    expect(text).not.toContain('pages.portSites.listenerState.unknown')
  })

  it('opens the merged create dialog with one default port row', async () => {
    const el = await renderAt('/sites', '/sites', <SitesListPage />)
    const createBtn = Array.from(el.querySelectorAll('button')).find(
      (button) => button.textContent?.trim() === 'pages.sites.newSite',
    )
    expect(createBtn).toBeTruthy()
    await act(async () => {
      createBtn?.click()
    })
    const dialogText = document.body.textContent ?? ''
    expect(dialogText).toContain('pages.portSites.createDescription')
    expect(dialogText).toContain('pages.portSites.addPortRow')
    expect(dialogText).toContain('pages.portSites.unmatchedAction')
    const portInput = Array.from(document.body.querySelectorAll('input')).find(
      (input) => (input as HTMLInputElement).value === '8080',
    )
    expect(portInput).toBeTruthy()
  })

  it('renders the virtual-sites list with chips, default pool and reorder controls', async () => {
    const el = await renderAt(
      `/sites/${SITE_ID}/virtual-sites`,
      '/sites/:siteId/virtual-sites',
      <VirtualSitesPage />,
    )
    const text = el.textContent ?? ''
    expect(text).toContain('api')
    expect(text).toContain('Host: api.example.com')
    expect(text).toContain('Header: x-tenant equals=b')
    expect(text).toContain('api-pool')
  })

  it('renders the virtual-site editor with match builder, routes and simulator', async () => {
    const el = await renderAt(
      `/sites/${SITE_ID}/virtual-sites/new`,
      '/sites/:siteId/virtual-sites/new',
      <VirtualSiteEditPage />,
    )
    const text = el.textContent ?? ''
    expect(text).toContain('pages.virtualSites.sections.basic')
    expect(text).toContain('pages.virtualSites.sections.match')
    expect(text).toContain('pages.virtualSites.sections.routes')
    expect(text).toContain('pages.simulator.title')
  })

  it('renders the site settings tab with ports editor, unmatched, static, IP ACL and socket notes', async () => {
    const el = await renderAt(
      `/sites/${SITE_ID}/settings`,
      '/sites/:siteId/settings',
      <SiteSettingsPage />,
    )
    const text = el.textContent ?? ''
    expect(text).toContain('pages.siteSettings.listenerTitle')
    expect(text).toContain('pages.siteSettings.ipAclTitle')
    expect(text).toContain('pages.portSites.advancedSocket')
    expect(text).toContain('pages.siteSettings.socketMovedHint')
    expect(text).not.toContain('pages.portSites.socket.backlogPending')
    expect(text).not.toContain('pages.portSites.socket.deferredPending')
    expect(text).not.toContain('pages.portSites.socket.proxyProtocolUnsupported')
    expect(text).not.toContain('pages.portSites.socket.acceptFilterUnsupported')
    const addrInput = Array.from(el.querySelectorAll('input')).find(
      (input) => (input as HTMLInputElement).value === '0.0.0.0',
    )
    expect(addrInput).toBeTruthy()
    const portInput = Array.from(el.querySelectorAll('input')).find(
      (input) => (input as HTMLInputElement).value === '8443',
    )
    expect(portInput).toBeTruthy()
    expect(el.querySelector('[data-port-id="port-1"]')).toBeTruthy()
    expect(el.querySelector('[data-port-id="port-2"]')).toBeTruthy()
  })

  it('saves the full port list with saved ids from the settings page', async () => {
    const el = await renderAt(
      `/sites/${SITE_ID}/settings`,
      '/sites/:siteId/settings',
      <SiteSettingsPage />,
    )
    const { sitesApi } = await import('@/api/sites')
    const updateMock = sitesApi.update as unknown as ReturnType<typeof vi.fn>
    updateMock.mockClear()
    const saveBtn = Array.from(el.querySelectorAll('button')).find(
      (button) => button.textContent?.trim() === 'common.save',
    )
    expect(saveBtn).toBeTruthy()
    await act(async () => {
      saveBtn?.click()
    })
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20))
    })
    expect(updateMock).toHaveBeenCalled()
    const [, payload] = updateMock.mock.calls[0]
    expect(payload.ports).toEqual([
      { id: 'port-1', listen_addr: '0.0.0.0', listen_port: 8080, protocol: 'http', socket_opts: {} },
      { id: 'port-2', listen_addr: '0.0.0.0', listen_port: 8443, protocol: 'https', socket_opts: {} },
    ])
  })
})

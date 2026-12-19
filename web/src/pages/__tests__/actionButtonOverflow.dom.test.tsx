// @vitest-environment jsdom
/**
 * Regression coverage for issue #162 — "button labels overflow".
 *
 * The tunnel list (节点 → 隧道) and the config-versions list render text
 * buttons inside a `width: 1%` action column. Without `whitespace-nowrap` a
 * CJK label is breakable after every glyph, so the auto table layout gave the
 * column its min-content width (one glyph) and "修复" / "吊销" / "查看" /
 * "回滚" stacked vertically and spilled out of the fixed-height button.
 *
 * The fix is two-layered and both layers are asserted here:
 *   1. `Button` itself never wraps its label (covers every action button in
 *      the console), and its icon / loading spinner never shrink.
 *   2. The two reported tables mark their action column `nowrap`, and the
 *      shared action containers (PageHeader / Dialog footer / Card footer)
 *      wrap whole buttons instead of crushing them.
 */
import { act, type ReactNode } from 'react'
import { createRoot } from 'react-dom/client'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { TunnelsTab } from '../tunnels/TunnelsTab'
import { ConfigVersionsPage } from '../ConfigVersionsPage'
import { Button } from '@/components/ui/Button'
import { Dialog } from '@/components/ui/Dialog'
import { PageHeader } from '@/components/PageHeader'
import { tunnelsApi } from '@/api/tunnels'
import { configVersionsApi } from '@/api/configVersions'
import { configBackupsApi } from '@/api/configBackups'
import { sitesApi } from '@/api/sites'
import type { Tunnel } from '@/api/types'

vi.mock('react-i18next', async (importOriginal) => ({
  ...(await importOriginal<typeof import('react-i18next')>()),
  useTranslation: () => ({ t: (key: string) => key }),
}))

vi.mock('@/components/ui/Toast', () => ({
  useToast: () => ({ success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() }),
}))

vi.mock('@/hooks', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/hooks')>()
  return { ...actual, useCanWrite: () => true }
})

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const tunnel: Tunnel = {
  id: '9c13c37b-0000-4000-8000-000000000001',
  name: 'sh-home',
  description: null,
  status: 'active',
  paired: true,
  enabled: true,
  connector_online: false,
  connector_version: null,
  connector_hostname: null,
  last_seen_at: null,
  targets: [],
  sites: [],
  ingress: ['edge.example.com:443'],
  sessions: [],
  created_at: '2026-12-16T12:00:00Z',
  updated_at: '2026-12-16T12:00:00Z',
}

const emptyPage = { items: [], total: 0, page: 1, page_size: 200 }

let container: HTMLDivElement
let root: ReturnType<typeof createRoot>

beforeEach(() => {
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
})

afterEach(() => {
  act(() => root.unmount())
  container.remove()
  document.body.innerHTML = ''
  vi.restoreAllMocks()
})

async function render(node: ReactNode) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, staleTime: Infinity } },
  })
  await act(async () => {
    root.render(
      <QueryClientProvider client={client}>
        <MemoryRouter>{node}</MemoryRouter>
      </QueryClientProvider>,
    )
  })
}

function buttonByText(label: string): HTMLButtonElement {
  const button = Array.from(document.querySelectorAll<HTMLButtonElement>('button')).find(
    (candidate) => candidate.textContent?.trim() === label,
  )
  expect(button, `button "${label}" should be rendered`).toBeDefined()
  return button as HTMLButtonElement
}

/**
 * A label-bearing button in a table action cell must keep its text on one
 * line, keep its icon from shrinking, and live in a nowrap cell so the auto
 * table layout widens the column instead of collapsing it to one glyph.
 */
function expectOneLineActionButton(
  button: HTMLButtonElement,
  label: string,
  { hasIcon }: { hasIcon: boolean },
) {
  const classes = button.className.split(/\s+/)
  expect(classes, `"${label}" label must not wrap`).toContain('whitespace-nowrap')
  expect(classes, `"${label}" icon must not shrink`).toContain('[&>svg]:shrink-0')
  if (hasIcon) {
    expect(button.querySelector('svg'), `"${label}" should carry its icon`).not.toBeNull()
  }

  const cell = button.closest('td')
  expect(cell, `"${label}" should sit inside a table cell`).not.toBeNull()
  expect(cell?.className.split(/\s+/), `"${label}" cell must be nowrap`).toContain(
    'whitespace-nowrap',
  )
}

describe('Button label layout (#162)', () => {
  it('never wraps its label and keeps the icon / spinner from shrinking', async () => {
    await act(async () => {
      root.render(
        <>
          <Button icon={<svg data-testid="icon" />}>修复</Button>
          <Button loading>保存</Button>
        </>,
      )
    })
    const [withIcon, loading] = Array.from(document.querySelectorAll('button'))
    expect(withIcon.className).toContain('whitespace-nowrap')
    expect(withIcon.className).toContain('[&>svg]:shrink-0')
    expect(loading.className).toContain('whitespace-nowrap')
    expect(loading.querySelector('span')?.className).toContain('shrink-0')
  })
})

describe('tunnel list action column (#162)', () => {
  it('keeps 修复 / 吊销 buttons on a single line', async () => {
    vi.spyOn(tunnelsApi, 'list').mockResolvedValue({
      items: [tunnel],
      total: 1,
      page: 1,
      page_size: 200,
    })
    vi.spyOn(tunnelsApi, 'settings').mockResolvedValue({
      id: 1,
      enabled: true,
      pairing_ttl_seconds: 600,
      max_streams_per_session: 64,
      max_targets_per_tunnel: 16,
      idle_timeout_seconds: 300,
      heartbeat_seconds: 15,
      session_token_ttl_seconds: 3600,
      updated_at: '2026-12-16T12:00:00Z',
    })

    await render(<TunnelsTab createOpen={false} onCreateOpenChange={() => {}} />)
    await act(async () => {
      await vi.waitFor(() => expect(document.querySelectorAll('tbody tr')).toHaveLength(1))
    })

    expectOneLineActionButton(buttonByText('pages.tunnels.repair'), 'pages.tunnels.repair', {
      hasIcon: false,
    })
    expectOneLineActionButton(buttonByText('pages.tunnels.revoke'), 'pages.tunnels.revoke', {
      hasIcon: false,
    })
  })
})

describe('config versions action column (#162)', () => {
  it('keeps 查看 / 回滚 buttons on a single line', async () => {
    vi.spyOn(configVersionsApi, 'list').mockResolvedValue([
      {
        id: 1,
        scope: 'global',
        site_id: null,
        site_domain: null,
        config_hash: 'abc123',
        source: 'api',
        actor: '973c3525-d4d1-41fc-b495-e73479b51109',
        summary: { sites: 1, routes: 2 },
        created_at: '2026-12-16T12:47:45Z',
      },
    ])
    vi.spyOn(configBackupsApi, 'list').mockResolvedValue([])
    vi.spyOn(configBackupsApi, 'listTargets').mockResolvedValue([])
    vi.spyOn(sitesApi, 'list').mockResolvedValue(emptyPage as never)

    await render(<ConfigVersionsPage />)
    await act(async () => {
      await vi.waitFor(() => expect(document.querySelectorAll('tbody tr')).toHaveLength(1))
    })

    expectOneLineActionButton(buttonByText('pages.configVersions.view'), 'pages.configVersions.view', {
      hasIcon: true,
    })
    expectOneLineActionButton(
      buttonByText('pages.configVersions.rollback'),
      'pages.configVersions.rollback',
      { hasIcon: true },
    )
  })
})

describe('shared action containers (#162)', () => {
  it('PageHeader wraps whole actions instead of clipping them', async () => {
    await act(async () => {
      root.render(
        <PageHeader
          title="节点"
          actions={<Button>创建隧道</Button>}
        />,
      )
    })
    const actions = buttonByText('创建隧道').parentElement
    expect(actions?.className).toContain('flex-wrap')
  })

  it('Dialog footer wraps whole buttons instead of crushing them', async () => {
    await act(async () => {
      root.render(
        <Dialog
          open
          onClose={() => {}}
          title="t"
          footer={
            <>
              <Button variant="ghost">取消</Button>
              <Button variant="primary">保存</Button>
            </>
          }
        />,
      )
    })
    const cancel = Array.from(document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button')).find(
      (button) => button.textContent === '取消',
    )
    expect(cancel).toBeDefined()
    const footer = cancel?.parentElement
    expect(footer?.className).toContain('flex-wrap')
  })
})

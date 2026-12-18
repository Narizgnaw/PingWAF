// @vitest-environment jsdom
import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ApplyPortDialog } from '../ApplyPortDialog'

vi.mock('react-i18next', async (importOriginal) => {
  const actual = await importOriginal<typeof import('react-i18next')>()
  return {
    ...actual,
    useTranslation: () => ({ t: (key: string) => key }),
  }
})

vi.mock('@/api/sites', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/api/sites')>()
  return {
    ...actual,
    sitesApi: { ...actual.sitesApi, apply: vi.fn(), applyStatus: vi.fn() },
  }
})

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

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
})

vi.mock('@tanstack/react-query', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@tanstack/react-query')>()
  return { ...actual, useQueryClient: () => ({ invalidateQueries: vi.fn() }) }
})

describe('ApplyPortDialog', () => {
  it('lists every addr:port with its protocol in the confirm dialog', async () => {
    await act(async () => {
      root.render(
        <ApplyPortDialog
          open
          siteId="site-1"
          siteName="门户"
          ports={[
            { id: 'p1', listen_addr: '0.0.0.0', listen_port: 8080, protocol: 'http' },
            { id: 'p2', listen_addr: '0.0.0.0', listen_port: 8443, protocol: 'https' },
          ]}
          onClose={() => undefined}
        />,
      )
    })
    const text = document.body.textContent ?? ''
    expect(text).toContain('pages.portSites.applyPortsLabel')
    expect(text).toContain('0.0.0.0:8080 HTTP')
    expect(text).toContain('0.0.0.0:8443 HTTPS')
    expect(text).toContain('pages.portSites.applyNow')
    expect(text).toContain('common.cancel')
    expect(text).toContain('pages.portSites.applyConfirmBody')
  })
})

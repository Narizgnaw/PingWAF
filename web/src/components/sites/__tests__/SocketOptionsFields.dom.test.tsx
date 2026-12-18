// @vitest-environment jsdom
import { act, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { SocketOptionsFields } from '../SocketOptionsFields'
import { normalizeSocketOpts } from '@/lib/portSites'
import type { SocketOpts } from '@/api/types'

vi.mock('react-i18next', async (importOriginal) => {
  const actual = await importOriginal<typeof import('react-i18next')>()
  return {
    ...actual,
    useTranslation: () => ({ t: (key: string) => key }),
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

function setInputValue(input: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
  setter?.call(input, value)
  input.dispatchEvent(new Event('input', { bubbles: true }))
}

function Harness({ listenAddr = '0.0.0.0' }: { listenAddr?: string }) {
  const [opts, setOpts] = useState<Required<SocketOpts>>(() => normalizeSocketOpts({}))
  return (
    <div>
      <SocketOptionsFields
        value={opts}
        onChange={(next) => setOpts(normalizeSocketOpts(next))}
        listenAddr={listenAddr}
      />
      <output data-testid="opts">{JSON.stringify(opts)}</output>
    </div>
  )
}

async function render(ui: React.ReactNode) {
  await act(async () => {
    root.render(ui)
  })
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 10))
  })
}

const opts = () => JSON.parse(container.querySelector('[data-testid="opts"]')?.textContent ?? '{}')

function findSwitch(key: string): HTMLButtonElement | undefined {
  return Array.from(container.querySelectorAll<HTMLButtonElement>('button[role="switch"]')).find(
    (button) => {
      const labelSpan = button.parentElement?.querySelector('label span')
      return labelSpan?.textContent === key
    },
  )
}

function inputByPlaceholder(placeholder: string): HTMLInputElement | undefined {
  return Array.from(container.querySelectorAll<HTMLInputElement>('input')).find(
    (input) => input.placeholder === placeholder,
  )
}

describe('SocketOptionsFields revised controls', () => {
  it('hides removed unsupported options and ipv6only on IPv4', async () => {
    await render(<Harness listenAddr="0.0.0.0" />)
    const text = container.textContent ?? ''
    expect(text).not.toContain('pages.portSites.socket.backlog')
    expect(text).not.toContain('pages.portSites.socket.deferred')
    expect(text).not.toContain('pages.portSites.socket.proxyProtocol')
    expect(text).not.toContain('pages.portSites.socket.acceptFilter')
    expect(text).not.toContain('backlogPending')
    expect(text).not.toContain('deferredPending')
    expect(text).not.toContain('proxyProtocolUnsupported')
    expect(text).not.toContain('acceptFilterUnsupported')
    expect(text).not.toContain('暂不支持')
    expect(findSwitch('pages.portSites.socket.ipv6only')).toBeUndefined()
    expect(text).toContain('pages.portSites.socket.reset')
  })

  it('shows ipv6only only for IPv6 bind addresses', async () => {
    await render(<Harness listenAddr="::" />)
    expect(findSwitch('pages.portSites.socket.ipv6only')).toBeTruthy()
  })

  it('toggles TCP Fast Open with a switch and defaults the queue to 4096', async () => {
    await render(<Harness />)
    expect(inputByPlaceholder('4096')).toBeUndefined()
    const fastopen = findSwitch('pages.portSites.socket.fastopen')
    expect(fastopen?.getAttribute('aria-checked')).toBe('false')
    await act(async () => {
      fastopen?.click()
    })
    expect(opts().fastopen).toBe(4096)
    const queue = inputByPlaceholder('4096')
    expect(queue?.value).toBe('4096')
    await act(async () => {
      if (queue) setInputValue(queue, '2048')
    })
    expect(opts().fastopen).toBe(2048)
    await act(async () => {
      findSwitch('pages.portSites.socket.fastopen')?.click()
    })
    expect(opts().fastopen).toBe(0)
    expect(inputByPlaceholder('4096')).toBeUndefined()
  })

  it('keeps buffer inputs empty when zero and shows the 212992 default hint', async () => {
    await render(<Harness />)
    const rcv = inputByPlaceholder('212992')
    expect(rcv).toBeTruthy()
    expect(rcv?.value).toBe('')
    expect(container.textContent).toContain('pages.portSites.socket.defaultBufHint')
    await act(async () => {
      if (rcv) setInputValue(rcv, '1024')
    })
    expect(opts().rcvbuf).toBe(1024)
    const updated = inputByPlaceholder('212992')
    // sndbuf still has the placeholder; rcvbuf no longer matches it
    const numericInputs = Array.from(container.querySelectorAll<HTMLInputElement>('input'))
    const rcvNow = numericInputs.find((input) => input.value === '1024')
    expect(rcvNow).toBeTruthy()
    await act(async () => {
      if (rcvNow) setInputValue(rcvNow, '')
    })
    expect(opts().rcvbuf).toBe(0)
    expect(updated).toBeDefined()
  })

  it('toggles keepalive master switch, defaults to 7200/75/9 and saves zeros when off', async () => {
    await render(<Harness />)
    expect(inputByPlaceholder('7200')).toBeUndefined()
    expect(inputByPlaceholder('75')).toBeUndefined()
    expect(inputByPlaceholder('9')).toBeUndefined()
    await act(async () => {
      findSwitch('pages.portSites.socket.keepalive')?.click()
    })
    expect(opts().so_keepalive).toEqual({ idle_secs: 7200, interval_secs: 75, count: 9 })
    expect(inputByPlaceholder('7200')?.value).toBe('7200')
    expect(inputByPlaceholder('75')?.value).toBe('75')
    expect(inputByPlaceholder('9')?.value).toBe('9')
    expect(container.textContent).toContain('pages.portSites.socket.keepaliveIdleHint')
    expect(container.textContent).toContain('pages.portSites.socket.keepaliveIntervalHint')
    expect(container.textContent).toContain('pages.portSites.socket.keepaliveCountHint')
    await act(async () => {
      findSwitch('pages.portSites.socket.keepalive')?.click()
    })
    expect(opts().so_keepalive).toEqual({ idle_secs: 0, interval_secs: 0, count: 0 })
    expect(inputByPlaceholder('7200')).toBeUndefined()
  })

  it('restores defaults from the reset button, clearing hidden legacy fields', async () => {
    await render(<Harness listenAddr="::" />)
    for (const key of [
      'pages.portSites.socket.reuseport',
      'pages.portSites.socket.ipv6only',
      'pages.portSites.socket.fastopen',
      'pages.portSites.socket.keepalive',
    ]) {
      await act(async () => {
        findSwitch(key)?.click()
      })
    }
    const rcv = Array.from(container.querySelectorAll<HTMLInputElement>('input')).find(
      (input) => input.placeholder === '212992',
    )
    await act(async () => {
      if (rcv) setInputValue(rcv, '4096')
    })
    expect(opts().reuseport).toBe(true)
    expect(opts().so_keepalive.idle_secs).toBe(7200)
    const resetBtn = Array.from(container.querySelectorAll('button')).find(
      (button) => button.textContent?.trim() === 'pages.portSites.socket.reset',
    )
    expect(resetBtn).toBeTruthy()
    await act(async () => {
      resetBtn?.click()
    })
    expect(opts()).toEqual(normalizeSocketOpts({}))
    expect(opts()).toMatchObject({
      reuseport: false,
      ipv6only: false,
      fastopen: 0,
      backlog: 0,
      deferred: false,
      proxy_protocol: false,
      accept_filter: '',
      rcvbuf: 0,
      sndbuf: 0,
      so_keepalive: { idle_secs: 0, interval_secs: 0, count: 0 },
    })
  })
})

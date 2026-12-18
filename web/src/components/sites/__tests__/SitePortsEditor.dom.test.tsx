// @vitest-environment jsdom
import { act, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { SitePortsEditor } from '../SitePortsEditor'
import {
  draftsToPortInputs,
  newSitePortDraft,
  type SitePortDraft,
} from '@/lib/portSites'

vi.mock('react-i18next', async (importOriginal) => {
  const actual = await importOriginal<typeof import('react-i18next')>()
  return {
    ...actual,
    useTranslation: () => ({ t: (key: string, options?: Record<string, unknown>) => {
      if (key === 'pages.portSites.portRow') return `pages.portSites.portRow:${String(options?.index)}`
      return key
    } }),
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

function Harness({
  initial,
  readOnly = false,
  showErrors = false,
}: {
  initial: SitePortDraft[]
  readOnly?: boolean
  showErrors?: boolean
}) {
  const [rows, setRows] = useState(initial)
  return (
    <div>
      <SitePortsEditor
        value={rows}
        onChange={setRows}
        readOnly={readOnly}
        showErrors={showErrors}
      />
      <output data-testid="payload">{JSON.stringify(draftsToPortInputs(rows))}</output>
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

const payload = () =>
  JSON.parse(container.querySelector('[data-testid="payload"]')?.textContent ?? '[]')

describe('SitePortsEditor', () => {
  it('adds/removes rows, switches protocol via radio and preserves saved ids', async () => {
    await render(
      <Harness
        initial={[
          newSitePortDraft({
            key: 'row1',
            id: 'saved-1',
            listen_addr: '0.0.0.0',
            listen_port: '8080',
            protocol: 'http',
          }),
        ]}
      />,
    )
    expect(container.querySelector('[data-port-id="saved-1"]')).toBeTruthy()
    expect(payload()).toEqual([
      {
        id: 'saved-1',
        listen_addr: '0.0.0.0',
        listen_port: 8080,
        protocol: 'http',
        socket_opts: {},
      },
    ])

    const deleteButtons = () =>
      Array.from(container.querySelectorAll<HTMLButtonElement>('button[aria-label="pages.portSites.removePort"]'))
    expect(deleteButtons()).toHaveLength(1)
    expect(deleteButtons()[0].disabled).toBe(true)

    const addBtn = Array.from(container.querySelectorAll('button')).find(
      (b) => b.textContent?.trim() === 'pages.portSites.addPortRow',
    )
    expect(addBtn).toBeTruthy()
    await act(async () => {
      addBtn?.click()
    })
    expect(deleteButtons()).toHaveLength(2)
    expect(payload()).toHaveLength(2)
    expect(payload()[1]).not.toHaveProperty('id')

    const rowRadios = Array.from(
      container.querySelectorAll<HTMLInputElement>('input[type="radio"]'),
    ).filter((r) => r.closest('[data-port-key], div') !== null)
    // First row has one checked radio (http) and the https radio switch works.
    const radios = Array.from(container.querySelectorAll<HTMLInputElement>('input[type="radio"]'))
    const row1Https = radios.find((r) => r.value === 'https')
    expect(row1Https).toBeTruthy()
    const row1 = row1Https?.closest('div.flex.flex-col')?.parentElement
    const checked = Array.from(
      (row1 ?? container).querySelectorAll<HTMLInputElement>('input[type="radio"]'),
    ).filter((r) => r.checked)
    expect(checked).toHaveLength(1)
    expect(checked[0].value).toBe('http')
    expect(rowRadios.length).toBe(4)

    await act(async () => {
      row1Https?.click()
    })
    expect(payload()[0].protocol).toBe('https')
    expect(payload()[0].id).toBe('saved-1')

    await act(async () => {
      deleteButtons()[1].click()
    })
    expect(deleteButtons()).toHaveLength(1)
    expect(payload()).toHaveLength(1)
  })

  it('renders read-only mode with lock hint and disabled controls', async () => {
    await render(
      <Harness
        readOnly
        initial={[
          newSitePortDraft({
            key: 'r1',
            id: 'saved-1',
            listen_addr: '0.0.0.0',
            listen_port: '8080',
            protocol: 'http',
          }),
          newSitePortDraft({
            key: 'r2',
            id: 'saved-2',
            listen_addr: '::',
            listen_port: '8443',
            protocol: 'https',
          }),
        ]}
      />,
    )
    expect(container.textContent).toContain('pages.portSites.portsReadOnlyHint')
    expect(container.querySelector('[data-port-id="saved-1"]')).toBeTruthy()
    const inputs = Array.from(container.querySelectorAll<HTMLInputElement>('input'))
    expect(inputs.length).toBeGreaterThan(0)
    expect(inputs.every((input) => input.disabled)).toBe(true)
    const buttons = Array.from(container.querySelectorAll<HTMLButtonElement>('button'))
    expect(buttons.every((button) => button.disabled || button.getAttribute('role') === 'switch')).toBe(
      true,
    )
  })

  it('shows inline address/port/duplicate errors', async () => {
    await render(
      <Harness
        showErrors
        initial={[
          newSitePortDraft({ key: 'a', listen_addr: 'example.com', listen_port: '70000' }),
          newSitePortDraft({ key: 'b', listen_addr: '0.0.0.0', listen_port: '8080' }),
          newSitePortDraft({ key: 'c', listen_addr: '0.0.0.0', listen_port: '8080' }),
        ]}
      />,
    )
    const text = container.textContent ?? ''
    expect(text).toContain('pages.portSites.listenAddrInvalid')
    expect(text).toContain('pages.portSites.listenPortInvalid')
    expect(text).toContain('pages.portSites.duplicatePort')
  })
})

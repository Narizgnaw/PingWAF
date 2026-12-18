import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Plus, Trash } from '@phosphor-icons/react'
import { Button } from '@/components/ui/Button'
import { Input } from '@/components/ui/Input'
import { Select } from '@/components/ui/Select'
import { Textarea } from '@/components/ui/Textarea'
import { parseHostPatterns } from '@/lib/portSites'
import type { HostPattern } from '@/api/types'

const HOST_TYPES = ['exact', 'wildcard', 'regex', 'any'] as const

/**
 * Host matcher editor: a row per pattern (type + value) plus a multi-line
 * paste box that auto-detects `exact` / `*.wildcard` / `~regex` / `any`.
 */
export function HostPatternEditor({
  hosts,
  onChange,
  disabled = false,
}: {
  hosts: HostPattern[]
  onChange: (next: HostPattern[]) => void
  disabled?: boolean
}) {
  const { t } = useTranslation()
  const [paste, setPaste] = useState('')

  const update = (index: number, patch: Partial<HostPattern>) => {
    onChange(hosts.map((item, i) => (i === index ? { ...item, ...patch } : item)))
  }

  const appendPasted = () => {
    const parsed = parseHostPatterns(paste)
    if (parsed.length === 0) return
    onChange([...hosts, ...parsed])
    setPaste('')
  }

  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-center justify-between">
        <span className="text-[13px] font-medium text-fg-subtle">
          {t('pages.virtualSites.hostsLabel')}
        </span>
        {!disabled && (
          <Button
            size="sm"
            variant="ghost"
            icon={<Plus weight="bold" className="h-3.5 w-3.5" />}
            onClick={() => onChange([...hosts, { type: 'exact', value: '' }])}
          >
            {t('common.add')}
          </Button>
        )}
      </div>

      {hosts.length === 0 && (
        <p className="text-xs text-fg-subtle">{t('pages.virtualSites.hostsEmpty')}</p>
      )}

      {hosts.map((host, index) => {
        const isAny = host.type === 'any'
        return (
          <div key={index} className="flex items-center gap-2">
            <div className="w-[120px] shrink-0">
              <Select
                value={host.type || 'exact'}
                disabled={disabled}
                aria-label={t('pages.virtualSites.hostType')}
                options={HOST_TYPES.map((type) => ({
                  value: type,
                  label: t(`pages.virtualSites.hostTypes.${type}`),
                }))}
                onChange={(e) => update(index, { type: e.target.value })}
              />
            </div>
            <div className="min-w-0 flex-1">
              <Input
                value={host.value ?? ''}
                disabled={disabled || isAny}
                className="pw-mono text-[13px]"
                placeholder={
                  host.type === 'wildcard'
                    ? '*.example.com'
                    : host.type === 'regex'
                      ? '^api-\\d+\\.example\\.com$'
                      : isAny
                        ? '*'
                        : 'api.example.com'
                }
                aria-label={t('pages.virtualSites.hostValue')}
                onChange={(e) => update(index, { value: e.target.value })}
              />
            </div>
            {!disabled && (
              <Button
                size="icon"
                variant="ghost"
                aria-label={t('common.remove')}
                className="hover:text-fg-danger"
                onClick={() => onChange(hosts.filter((_, i) => i !== index))}
                icon={<Trash weight="duotone" className="h-4 w-4" />}
              />
            )}
          </div>
        )
      })}

      {!disabled && (
        <div className="flex flex-col gap-2 rounded-md border border-line bg-recessed/30 p-3">
          <Textarea
            label={t('pages.virtualSites.pasteHostsLabel')}
            hint={t('pages.virtualSites.pasteHostsHint')}
            className="pw-mono text-[13px]"
            rows={2}
            value={paste}
            placeholder={'api.example.com\n*.static.example.com\n~^web-\\d+\\.example\\.com$'}
            onChange={(e) => setPaste(e.target.value)}
          />
          <div className="flex justify-end">
            <Button
              size="sm"
              variant="secondary"
              disabled={!paste.trim()}
              onClick={appendPasted}
            >
              {t('pages.virtualSites.parsePaste')}
            </Button>
          </div>
        </div>
      )}
    </div>
  )
}

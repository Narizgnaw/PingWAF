import { useTranslation } from 'react-i18next'
import { Plus, Trash } from '@phosphor-icons/react'
import { Button } from '@/components/ui/Button'
import { Input } from '@/components/ui/Input'
import { Select } from '@/components/ui/Select'
import type { MatchCondition } from '@/api/types'

/** Condition rows (Header / Query / Cookie): name + op(exists|equals) + value + case sensitivity. */
export function ConditionListEditor({
  label,
  hint,
  list,
  onChange,
  disabled = false,
}: {
  label: string
  hint?: string
  list: MatchCondition[]
  onChange: (next: MatchCondition[]) => void
  disabled?: boolean
}) {
  const { t } = useTranslation()

  const update = (index: number, patch: Partial<MatchCondition>) => {
    onChange(list.map((item, i) => (i === index ? { ...item, ...patch } : item)))
  }

  return (
    <div className="flex flex-col gap-2">
      <div className="flex items-center justify-between">
        <span className="text-[13px] font-medium text-fg-subtle">{label}</span>
        {!disabled && (
          <Button
            size="sm"
            variant="ghost"
            icon={<Plus weight="bold" className="h-3.5 w-3.5" />}
            onClick={() =>
              onChange([...list, { name: '', op: 'equals', value: '', case_sensitive: false }])
            }
          >
            {t('common.add')}
          </Button>
        )}
      </div>
      {list.map((condition, index) => {
        const isExists = condition.op === 'exists'
        return (
          <div key={index} className="flex flex-wrap items-center gap-2">
            <div className="min-w-[140px] flex-1">
              <Input
                value={condition.name}
                placeholder={t('pages.virtualSites.condition.namePlaceholder')}
                aria-label={t('pages.virtualSites.condition.name')}
                disabled={disabled}
                onChange={(e) => update(index, { name: e.target.value })}
              />
            </div>
            <div className="w-[110px]">
              <Select
                value={condition.op || 'equals'}
                options={[
                  { value: 'equals', label: 'equals' },
                  { value: 'exists', label: 'exists' },
                ]}
                disabled={disabled}
                aria-label={t('pages.virtualSites.condition.op')}
                onChange={(e) => update(index, { op: e.target.value })}
              />
            </div>
            <div className="min-w-[120px] flex-1">
              <Input
                value={condition.value ?? ''}
                placeholder={isExists ? '—' : t('common.value')}
                aria-label={t('common.value')}
                disabled={disabled || isExists}
                onChange={(e) => update(index, { value: e.target.value })}
              />
            </div>
            <label className="flex items-center gap-1.5 text-xs text-fg-subtle">
              <input
                type="checkbox"
                className="rounded border-border accent-brand"
                checked={Boolean(condition.case_sensitive)}
                disabled={disabled || isExists}
                onChange={(e) => update(index, { case_sensitive: e.target.checked })}
              />
              Aa
            </label>
            {!disabled && (
              <Button
                size="icon"
                variant="ghost"
                aria-label={t('common.remove')}
                className="hover:text-fg-danger"
                onClick={() => onChange(list.filter((_, i) => i !== index))}
                icon={<Trash weight="duotone" className="h-4 w-4" />}
              />
            )}
          </div>
        )
      })}
      {hint && <p className="text-xs leading-relaxed text-fg-subtle">{hint}</p>}
    </div>
  )
}

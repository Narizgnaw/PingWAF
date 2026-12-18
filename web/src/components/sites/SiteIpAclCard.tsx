import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Plus, Trash } from '@phosphor-icons/react'
import { Button } from '@/components/ui/Button'
import { Input } from '@/components/ui/Input'
import { Select } from '@/components/ui/Select'
import { Textarea } from '@/components/ui/Textarea'
import { Badge } from '@/components/ui/Badge'
import { ConfirmDialog } from '@/components/ui/ConfirmDialog'
import { useToast } from '@/components/ui/Toast'
import { ipRulesApi, ipRuleKeys, parseIpList } from '@/api/ipRules'
import type { CreateIpRuleRequest, IpRule } from '@/api/types'

/**
 * Port-level IP allow/deny rules rendered on the site settings tab.
 *
 * Uses the existing `/sites/{id}/ip-rules` endpoints and keeps only the
 * site-scoped rows (`virtual_site_id` absent/null); virtual-site policies are
 * managed from their own editor. A missing backend endpoint degrades to an
 * inline note instead of blocking the rest of the settings form.
 */
export function SiteIpAclCard({ siteId, canWrite }: { siteId: string; canWrite: boolean }) {
  const { t } = useTranslation()
  const toast = useToast()
  const queryClient = useQueryClient()
  const [name, setName] = useState('')
  const [action, setAction] = useState<'allow' | 'block'>('block')
  const [ranges, setRanges] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [pendingDelete, setPendingDelete] = useState<IpRule | null>(null)

  const rulesQuery = useQuery({
    queryKey: ipRuleKeys.list(siteId),
    queryFn: () => ipRulesApi.list(siteId),
    enabled: Boolean(siteId),
    retry: false,
  })

  const rules = (rulesQuery.data?.items ?? []).filter((rule) => {
    const vsId = (rule as unknown as { virtual_site_id?: string | null }).virtual_site_id
    return !vsId
  })

  const invalidate = () => {
    void queryClient.invalidateQueries({ queryKey: ipRuleKeys.all(siteId) })
    void queryClient.invalidateQueries({ queryKey: ['sites', siteId] })
  }

  const createRule = useMutation({
    mutationFn: (data: CreateIpRuleRequest) => ipRulesApi.create(siteId, data),
    onSuccess: () => {
      toast.success(t('pages.siteSettings.ipAclAdded'))
      setName('')
      setRanges('')
      setError(null)
      invalidate()
    },
    onError: (err) => {
      setError(err instanceof Error ? err.message : String(err))
    },
    meta: { silentToast: true },
  })

  const deleteRule = useMutation({
    mutationFn: (id: string) => ipRulesApi.delete(siteId, id),
    onSuccess: () => {
      toast.success(t('pages.siteSettings.ipAclDeleted'))
      setPendingDelete(null)
      invalidate()
    },
  })

  const addRule = () => {
    const parsed = parseIpList(ranges)
    if (parsed.invalid.length > 0) {
      setError(t('pages.ipRules.bulkInvalid', { invalid: parsed.invalid.join(', ') }))
      return
    }
    if (parsed.valid.length === 0) {
      setError(t('pages.siteSettings.ipAclRangesRequired'))
      return
    }
    setError(null)
    createRule.mutate({
      name: name.trim() || parsed.valid[0],
      ip_ranges: parsed.valid,
      action,
      enabled: true,
      priority: 0,
    })
  }

  return (
    <div className="flex flex-col gap-4">
      {rulesQuery.isError ? (
        <p className="rounded-md border border-line bg-recessed/40 px-3 py-2 text-xs text-fg-subtle">
          {t('pages.siteSettings.ipAclLoadFailed')}
        </p>
      ) : rules.length > 0 ? (
        <ul className="divide-y divide-line rounded-md border border-line">
          {rules.map((rule) => (
            <li key={rule.id} className="flex flex-wrap items-center gap-2 px-3 py-2 text-[13px]">
              <Badge tone={rule.action === 'allow' ? 'success' : rule.action === 'block' ? 'danger' : 'warning'}>
                {t(`actions.${rule.action}`, rule.action)}
              </Badge>
              <span className="font-medium text-fg-strong">{rule.name}</span>
              <span className="pw-mono min-w-0 flex-1 truncate text-xs text-fg-subtle" title={rule.ip_ranges.join(', ')}>
                {rule.ip_ranges.join(', ')}
              </span>
              {canWrite && (
                <Button
                  size="icon"
                  variant="ghost"
                  aria-label={`${t('common.delete')}: ${rule.name}`}
                  className="hover:text-fg-danger"
                  onClick={() => setPendingDelete(rule)}
                  icon={<Trash weight="duotone" className="h-4 w-4" />}
                />
              )}
            </li>
          ))}
        </ul>
      ) : (
        <p className="text-xs text-fg-subtle">{t('pages.siteSettings.ipAclEmpty')}</p>
      )}

      {canWrite && (
        <div className="flex flex-col gap-3 rounded-md border border-line bg-recessed/30 p-3">
          {error && (
            <p role="alert" className="text-xs text-fg-danger">
              {error}
            </p>
          )}
          <div className="grid gap-3 sm:grid-cols-[1fr_150px]">
            <Input
              label={t('pages.siteSettings.ipAclRuleName')}
              value={name}
              placeholder={t('pages.siteSettings.ipAclRuleNamePlaceholder')}
              onChange={(e) => setName(e.target.value)}
            />
            <Select
              label={t('pages.siteSettings.ipAclAction')}
              value={action}
              options={[
                { value: 'block', label: t('pages.siteSettings.ipAclBlock') },
                { value: 'allow', label: t('pages.siteSettings.ipAclAllow') },
              ]}
              onChange={(e) => setAction(e.target.value === 'allow' ? 'allow' : 'block')}
            />
          </div>
          <Textarea
            label={t('pages.siteSettings.ipAclRanges')}
            hint={t('pages.siteSettings.ipAclRangesHint')}
            mono
            rows={3}
            value={ranges}
            placeholder={'10.0.0.0/8\n192.168.1.10'}
            onChange={(e) => setRanges(e.target.value)}
          />
          <div className="flex justify-end">
            <Button
              size="sm"
              variant="secondary"
              loading={createRule.isPending}
              icon={<Plus weight="bold" className="h-3.5 w-3.5" />}
              onClick={addRule}
            >
              {t('pages.siteSettings.ipAclAdd')}
            </Button>
          </div>
        </div>
      )}

      <ConfirmDialog
        open={pendingDelete !== null}
        onClose={() => setPendingDelete(null)}
        onConfirm={() => pendingDelete && deleteRule.mutate(pendingDelete.id)}
        title={t('pages.siteSettings.ipAclDeleteTitle')}
        description={t('pages.siteSettings.ipAclDeleteDescription')}
        confirmLabel={t('common.delete')}
        loading={deleteRule.isPending}
      >
        {pendingDelete && (
          <div className="rounded-md border border-line bg-recessed px-3 py-2">
            <p className="text-[13px] font-medium text-fg-strong">{pendingDelete.name}</p>
            <p className="pw-mono mt-0.5 text-xs text-fg-subtle">{pendingDelete.ip_ranges.join(', ')}</p>
          </div>
        )}
      </ConfirmDialog>
    </div>
  )
}

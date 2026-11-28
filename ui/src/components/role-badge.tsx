import type { Evidence } from "@/bridge"
import { Badge } from "@/components/ui/badge"
import { evidenceLabels, type RoleVariant } from "@/lib/labels"

export function RoleBadge({
  variant,
  children,
}: {
  variant: RoleVariant
  children: React.ReactNode
}) {
  return (
    <Badge variant={variant} className="rounded-md">
      {children}
    </Badge>
  )
}

export function EvidenceBadge({ evidence }: { evidence: Evidence }) {
  const { label, variant } = evidenceLabels[evidence]
  return <RoleBadge variant={variant}>{label}</RoleBadge>
}

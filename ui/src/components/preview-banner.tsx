import { FlaskConicalIcon } from "lucide-react"

/**
 * Tops every screen of the browser preview, where the mock bridge answers with fixtures: nothing on it is this PC's,
 * and nothing it does reaches Windows. Not sticky, so it never covers the control that has focus.
 */
export function PreviewBanner() {
  return (
    <div className="border-b border-border bg-warning-tint text-warning-tint-foreground">
      <p className="mx-auto flex w-full max-w-[880px] items-start gap-2 px-6 py-2 text-sm md:px-10">
        <FlaskConicalIcon className="mt-0.5 size-4 shrink-0" aria-hidden />
        <span className="min-w-0">
          <span className="font-medium">Demo data.</span> This browser preview
          shows a made-up PC. Nothing here is read from or changes Windows.
        </span>
      </p>
    </div>
  )
}

// Turns the icon source (source.png: a stepped, slashed zero in pixel art) into assets/zeroframe.ico and the UI's
// ui/public/zeroframe.png, both cropped to the drawing so it fills the icon.
//
//   bun assets/icon/make.mjs
import { readFileSync, writeFileSync } from "node:fs"
import { fileURLToPath } from "node:url"
import { contentBox, downscale, ico, png, readPng } from "./image.mjs"

const SIZES = [16, 20, 24, 30, 32, 36, 40, 48, 64, 256]
const UI_SIZE = 128 // the favicon and the sidebar logo, which is 24 CSS pixels

const at = (path) => fileURLToPath(new URL(path, import.meta.url))
const source = readPng(readFileSync(at("./source.png")))

// A square around the drawing, which then takes 94% of the icon's height.
const box = contentBox(source)
const side = Math.round(Math.max(box.x1 - box.x0, box.y1 - box.y0) / 0.94)
const square = { x: (box.x0 + box.x1 - side) / 2, y: (box.y0 + box.y1 - side) / 2, side }

writeFileSync(at("../zeroframe.ico"), ico(SIZES.map((size) => ({ size, rgba: downscale(source, square, size) }))))
writeFileSync(at("../../ui/public/zeroframe.png"), png(UI_SIZE, UI_SIZE, downscale(source, square, UI_SIZE)))
console.log(`Drawing ${box.x1 - box.x0}x${box.y1 - box.y0} at ${box.x0},${box.y0}; square side ${side}`)

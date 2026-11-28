// PNG reading and writing, area-averaged downscaling and an ICO writer. No dependencies.
import { deflateSync, inflateSync } from "node:zlib"

/** Decodes an 8-bit RGBA PNG without interlacing, which is what the icon source is. */
export function readPng(bytes) {
  let width = 0, height = 0
  const idat = []
  for (let pos = 8; pos < bytes.length; ) {
    const length = bytes.readUInt32BE(pos)
    const type = bytes.toString("ascii", pos + 4, pos + 8)
    const data = bytes.subarray(pos + 8, pos + 8 + length)
    if (type === "IHDR") {
      width = data.readUInt32BE(0)
      height = data.readUInt32BE(4)
      if (data[8] !== 8 || data[9] !== 6 || data[12] !== 0) throw new Error("Expected an 8-bit RGBA PNG without interlacing")
    } else if (type === "IDAT") idat.push(data)
    pos += length + 12
  }
  const raw = inflateSync(Buffer.concat(idat))
  const stride = width * 4
  const rgba = Buffer.alloc(stride * height)
  for (let y = 0; y < height; y++) {
    const filter = raw[y * (stride + 1)], line = y * (stride + 1) + 1, row = y * stride
    for (let x = 0; x < stride; x++) {
      const a = x >= 4 ? rgba[row + x - 4] : 0 // left
      const b = y > 0 ? rgba[row - stride + x] : 0 // up
      const c = x >= 4 && y > 0 ? rgba[row - stride + x - 4] : 0 // up left
      let predicted = 0
      if (filter === 1) predicted = a
      else if (filter === 2) predicted = b
      else if (filter === 3) predicted = (a + b) >> 1
      else if (filter === 4) {
        const p = a + b - c, pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c)
        predicted = pa <= pb && pa <= pc ? a : pb <= pc ? b : c
      }
      rgba[row + x] = (raw[line + x] + predicted) & 0xff
    }
  }
  return { width, height, rgba }
}

/** The smallest box holding every pixel that isn't (nearly) transparent. */
export function contentBox({ width, height, rgba }) {
  let x0 = width, y0 = height, x1 = 0, y1 = 0
  for (let y = 0; y < height; y++)
    for (let x = 0; x < width; x++)
      if (rgba[(y * width + x) * 4 + 3] > 8) {
        x0 = Math.min(x0, x); x1 = Math.max(x1, x + 1)
        y0 = Math.min(y0, y); y1 = Math.max(y1, y + 1)
      }
  return { x0, y0, x1, y1 }
}

/**
 * Averages the square { x, y, side } of the image down to size x size, with alpha-weighted color so transparent
 * pixels don't darken the edges. Outside the image counts as transparent.
 */
export function downscale(image, square, size) {
  const out = Buffer.alloc(size * size * 4)
  const k = square.side / size
  const n = Math.max(16, Math.ceil(k)) // samples per axis per pixel: at least one per source pixel
  for (let y = 0; y < size; y++)
    for (let x = 0; x < size; x++) {
      let alpha = 0, r = 0, g = 0, b = 0
      for (let j = 0; j < n; j++)
        for (let i = 0; i < n; i++) {
          const sx = Math.floor(square.x + (x + (i + 0.5) / n) * k)
          const sy = Math.floor(square.y + (y + (j + 0.5) / n) * k)
          if (sx < 0 || sy < 0 || sx >= image.width || sy >= image.height) continue
          const o = (sy * image.width + sx) * 4, a = image.rgba[o + 3]
          alpha += a
          r += image.rgba[o] * a
          g += image.rgba[o + 1] * a
          b += image.rgba[o + 2] * a
        }
      const o = (y * size + x) * 4
      if (alpha > 0) {
        out[o] = Math.round(r / alpha)
        out[o + 1] = Math.round(g / alpha)
        out[o + 2] = Math.round(b / alpha)
      }
      out[o + 3] = Math.round(alpha / (n * n))
    }
  return out
}

const crcTable = Array.from({ length: 256 }, (_, n) => {
  let c = n
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1
  return c >>> 0
})

function crc32(bytes) {
  let c = 0xffffffff
  for (const b of bytes) c = crcTable[(c ^ b) & 0xff] ^ (c >>> 8)
  return (c ^ 0xffffffff) >>> 0
}

function chunk(type, data) {
  const length = Buffer.alloc(4)
  length.writeUInt32BE(data.length)
  const body = Buffer.concat([Buffer.from(type, "ascii"), data])
  const crc = Buffer.alloc(4)
  crc.writeUInt32BE(crc32(body))
  return Buffer.concat([length, body, crc])
}

/** An 8-bit RGBA PNG. */
export function png(width, height, rgba) {
  const header = Buffer.alloc(13)
  header.writeUInt32BE(width, 0)
  header.writeUInt32BE(height, 4)
  header[8] = 8 // bit depth
  header[9] = 6 // RGBA
  const rows = Buffer.alloc((width * 4 + 1) * height) // each row starts with filter type 0
  for (let y = 0; y < height; y++) rgba.copy(rows, y * (width * 4 + 1) + 1, y * width * 4, (y + 1) * width * 4)
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", header),
    chunk("IDAT", deflateSync(rows, { level: 9 })),
    chunk("IEND", Buffer.alloc(0)),
  ])
}

/** A 32-bit DIB as an ICO stores it: double height, bottom-up BGRA, then an AND mask that alpha makes unused. */
function dib(size, rgba) {
  const header = Buffer.alloc(40)
  header.writeUInt32LE(40, 0)
  header.writeInt32LE(size, 4)
  header.writeInt32LE(size * 2, 8)
  header.writeUInt16LE(1, 12) // planes
  header.writeUInt16LE(32, 14) // bits per pixel
  const pixels = Buffer.alloc(size * size * 4)
  for (let y = 0; y < size; y++)
    for (let x = 0; x < size; x++) {
      const s = (y * size + x) * 4, d = ((size - 1 - y) * size + x) * 4
      pixels[d] = rgba[s + 2]
      pixels[d + 1] = rgba[s + 1]
      pixels[d + 2] = rgba[s]
      pixels[d + 3] = rgba[s + 3]
    }
  return Buffer.concat([header, pixels, Buffer.alloc(Math.ceil(size / 32) * 4 * size)])
}

/** images: [{ size, rgba }]. Sizes below 256 are stored as DIBs, which every icon reader handles; 256 as PNG. */
export function ico(images) {
  const blobs = images.map(({ size, rgba }) => (size >= 256 ? png(size, size, rgba) : dib(size, rgba)))
  const header = Buffer.alloc(6)
  header.writeUInt16LE(1, 2) // type: icon
  header.writeUInt16LE(images.length, 4)
  const directory = Buffer.alloc(16 * images.length)
  let offset = header.length + directory.length
  images.forEach(({ size }, i) => {
    const e = i * 16
    directory[e] = directory[e + 1] = size >= 256 ? 0 : size // 0 means 256
    directory.writeUInt16LE(1, e + 4) // planes
    directory.writeUInt16LE(32, e + 6) // bits per pixel
    directory.writeUInt32LE(blobs[i].length, e + 8)
    directory.writeUInt32LE(offset, e + 12)
    offset += blobs[i].length
  })
  return Buffer.concat([header, directory, ...blobs])
}

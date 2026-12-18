"""The car radio's own icon on the game's radio wheel (`apps/palmline/src/radio_menu/icon.rs`): the project icon
(`apps/palmline/assets/radio/wheel-icon.png`) as the game's wheel icons are, 256 x 256 pixels of R8G8B8A8 in rows,
one level, straight alpha. Written once and kept beside the picture (`wheel-icon.rgba`, 262144 bytes), which the
program builds in; run again after the picture changes. Python's standard library only (zlib for the picture):
an 8-bit RGBA or RGB picture without interlacing, scaled bilinearly with its colours weighted by their alpha.
Usage: wheel_icon.py <in.png> <out.rgba>"""
import struct
import sys
import zlib

SIDE = 256


def decode(path):
    data = open(path, 'rb').read()
    if data[:8] != b'\x89PNG\r\n\x1a\n':
        sys.exit('not a PNG picture')
    at, idat, head = 8, b'', None
    while at < len(data):
        n, kind = struct.unpack('>I4s', data[at:at + 8])
        body = data[at + 8:at + 8 + n]
        if kind == b'IHDR':
            head = struct.unpack('>IIBBBBB', body)
        elif kind == b'IDAT':
            idat += body
        at += 12 + n
    w, h, depth, colour, _, _, interlace = head
    if depth != 8 or colour not in (2, 6) or interlace:
        sys.exit('only 8-bit RGB or RGBA pictures without interlacing')
    bpp = 4 if colour == 6 else 3
    raw = zlib.decompress(idat)
    stride = w * bpp
    rows, prev, at = [], bytearray(stride), 0
    for _ in range(h):
        kind, line = raw[at], bytearray(raw[at + 1:at + 1 + stride])
        at += 1 + stride
        for i in range(stride):
            a = line[i - bpp] if i >= bpp else 0
            b = prev[i]
            c = prev[i - bpp] if i >= bpp else 0
            if kind == 1:
                line[i] = (line[i] + a) & 0xFF
            elif kind == 2:
                line[i] = (line[i] + b) & 0xFF
            elif kind == 3:
                line[i] = (line[i] + (a + b) // 2) & 0xFF
            elif kind == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                line[i] = (line[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 0xFF
        rows.append(line)
        prev = line
    px = []
    for line in rows:
        for x in range(w):
            p = line[x * bpp:x * bpp + bpp]
            px.append(tuple(p) if bpp == 4 else (p[0], p[1], p[2], 255))
    return w, h, px


def scale(w, h, px, side):
    out = bytearray(side * side * 4)
    for y in range(side):
        sy = min(max((y + 0.5) * h / side - 0.5, 0.0), h - 1.0)
        y0 = int(sy)
        y1, fy = min(y0 + 1, h - 1), sy - int(sy)
        for x in range(side):
            sx = min(max((x + 0.5) * w / side - 0.5, 0.0), w - 1.0)
            x0 = int(sx)
            x1, fx = min(x0 + 1, w - 1), sx - int(sx)
            acc = [0.0, 0.0, 0.0, 0.0]
            for (xx, yy, k) in ((x0, y0, (1 - fx) * (1 - fy)), (x1, y0, fx * (1 - fy)),
                                (x0, y1, (1 - fx) * fy), (x1, y1, fx * fy)):
                r, g, b, a = px[yy * w + xx]
                acc[0] += r * a * k
                acc[1] += g * a * k
                acc[2] += b * a * k
                acc[3] += a * k
            o = 4 * (y * side + x)
            if acc[3] > 0:
                for i in range(3):
                    out[o + i] = min(255, round(acc[i] / acc[3]))
            out[o + 3] = min(255, round(acc[3]))
    return out


if __name__ == '__main__':
    w, h, px = decode(sys.argv[1])
    out = scale(w, h, px, SIDE)
    open(sys.argv[2], 'wb').write(out)
    print('%dx%d -> %dx%d, %d bytes' % (w, h, SIDE, SIDE, len(out)))

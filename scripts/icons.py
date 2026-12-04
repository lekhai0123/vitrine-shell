"""Draws the application icons (assets/icons/*.svg) and builds the .ico files the executables embed.

    python scripts/icons.py

Needs Microsoft Edge (to render the SVGs) and ImageMagick (`magick`, to make the .ico). The .ico files are committed, so
an ordinary build needs neither.
"""
import math, os, shutil, subprocess, tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, 'assets', 'icons')
EDGE = r'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe'
SIZES = [16, 20, 24, 32, 40, 48, 64, 256]

# name: (light colour, dark colour, glyph)
ICONS = {
    'vitrine': ('#5ac8fa', '#5e5ce6', 'v'),
    'files': ('#62c8ff', '#0a6bf2', 'folder'),
    'launchpad': ('#a29fff', '#5b45da', 'grid'),
    'search': ('#a4a9b8', '#4b4e5b', 'search'),
    'settings': ('#bfc3cc', '#5f636c', 'gear'),
    'overview': ('#78e0d0', '#0b8a8a', 'windows'),
}

def glyph(kind):
    w = '#ffffff'
    if kind == 'v':
        return f'<path d="M78 82 L128 182 L178 82" fill="none" stroke="{w}" stroke-width="30" stroke-linecap="round" stroke-linejoin="round"/>'
    if kind == 'folder':
        return (f'<path d="M58 92 a14 14 0 0 1 14 -14 h38 l16 16 h58 a14 14 0 0 1 14 14 v76 a14 14 0 0 1 -14 14 h-112 '
                f'a14 14 0 0 1 -14 -14 z" fill="{w}"/>'
                '<rect x="58" y="112" width="140" height="6" fill="#000" fill-opacity="0.10"/>')
    if kind == 'grid':
        cells = []
        for r in range(3):
            for c in range(3):
                cells.append(f'<rect x="{68 + c * 44}" y="{68 + r * 44}" width="32" height="32" rx="9" fill="{w}"/>')
        return ''.join(cells)
    if kind == 'search':
        return (f'<circle cx="114" cy="114" r="42" fill="none" stroke="{w}" stroke-width="22"/>'
                f'<line x1="146" y1="146" x2="186" y2="186" stroke="{w}" stroke-width="26" stroke-linecap="round"/>')
    if kind == 'gear':
        teeth = ''.join(
            f'<rect x="116" y="50" width="24" height="40" rx="6" fill="{w}" transform="rotate({a} 128 128)"/>'
            for a in range(0, 360, 45))
        return teeth + f'<circle cx="128" cy="128" r="58" fill="{w}"/><circle cx="128" cy="128" r="24" fill="url(#g)"/>'
    if kind == 'windows':
        return ('<rect x="58" y="70" width="104" height="80" rx="12" fill="#ffffff" fill-opacity="0.55"/>'
                f'<rect x="94" y="106" width="104" height="80" rx="12" fill="{w}"/>'
                '<rect x="94" y="106" width="104" height="18" rx="9" fill="#000" fill-opacity="0.10"/>')
    raise ValueError(kind)

def svg(light, dark, kind):
    return f'''<svg xmlns="http://www.w3.org/2000/svg" width="256" height="256" viewBox="0 0 256 256">
  <defs>
    <linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="{light}"/><stop offset="1" stop-color="{dark}"/></linearGradient>
    <linearGradient id="shine" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fff" stop-opacity="0.28"/><stop offset="0.5" stop-color="#fff" stop-opacity="0"/></linearGradient>
  </defs>
  <rect x="8" y="8" width="240" height="240" rx="56" fill="url(#g)"/>
  <rect x="8" y="8" width="240" height="240" rx="56" fill="url(#shine)"/>
  {glyph(kind)}
</svg>
'''

def write_ico(path, pngs):
    """An .ico whose images are PNG, as Windows has read them since Vista: a fraction of the size of bitmaps."""
    import struct
    images = [open(p, 'rb').read() for p in pngs]
    head = struct.pack('<HHH', 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries, data = b'', b''
    for p, img in zip(pngs, images):
        s = int(p.rsplit('-', 1)[1].split('.')[0])
        entries += struct.pack('<BBBBHHII', s % 256, s % 256, 0, 0, 1, 32, len(img), offset + len(data))
        data += img
    open(path, 'wb').write(head + entries + data)

def main():
    os.makedirs(OUT, exist_ok=True)
    tmp = tempfile.mkdtemp()
    try:
        for name, (light, dark, kind) in ICONS.items():
            path = os.path.join(OUT, name + '.svg')
            open(path, 'w', encoding='utf8', newline='\n').write(svg(light, dark, kind))
            png = os.path.join(tmp, name + '.png')
            # Rendered large and transparent, then scaled down per size.
            for _ in range(3):
                subprocess.run([EDGE, '--headless=new', '--disable-gpu', '--hide-scrollbars',
                                '--default-background-color=00000000', '--force-device-scale-factor=2',
                                '--window-size=256,256', f'--screenshot={png}', 'file:///' + path.replace('\\', '/')],
                               capture_output=True, timeout=90)
                if os.path.exists(png):
                    break
            sized = []
            for s in SIZES:
                p = os.path.join(tmp, f'{name}-{s}.png')
                subprocess.run(['magick', png, '-filter', 'Lanczos', '-resize', f'{s}x{s}', '-define',
                                'png:color-type=6', p], check=True)
                sized.append(p)
            ico = os.path.join(OUT, name + '.ico')
            write_ico(ico, sized)
            print(name, os.path.getsize(ico), 'bytes')
    finally:
        shutil.rmtree(tmp, ignore_errors=True)

if __name__ == '__main__':
    main()

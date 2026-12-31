"""One synthetic RGB frame. Compare RGB and YUV separately; not an app benchmark."""
from subprocess import run


def convert(frame, src, dst):
    return run(
        ['ffmpeg', '-nostdin', '-v', 'error', '-f', 'rawvideo', '-pixel_format', src,
         '-video_size', '256x256', '-i', 'pipe:0', '-frames:v', '1', '-pix_fmt', dst,
         '-f', 'rawvideo', 'pipe:1'], input=frame, capture_output=True, check=True
    ).stdout


def main():
    rgb = bytes(c for y in range(256) for x in range(256) for c in (x, y, x ^ y))
    for fmt in ('yuv420p', 'yuv444p', 'gbrp'):
        intermediate = convert(rgb, 'rgb24', fmt)
        restored = convert(intermediate, fmt, 'rgb24')
        if len(restored) != len(rgb):
            raise ValueError('unexpected frame size')
        diff = [abs(a - b) for a, b in zip(rgb, restored)]
        pixels = sum(any(diff[i:i+3]) for i in range(0, len(diff), 3))
        print(f'{fmt}: {pixels}/65536 pixels differ; max channel error = {max(diff)}')
        if fmt == 'gbrp' and pixels:
            raise ValueError('RGB channel permutation failed')


if __name__ == '__main__':
    main()

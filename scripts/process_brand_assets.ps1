# Processes the user-provided brand artwork into high-DPI RGBA PNGs, multi-size Windows .ico,
# and NSIS installer wizard bitmaps.
param(
    [string]$LogoJpg = "C:/Users/bibas/.gemini/antigravity/brain/0629f151-9ab1-471c-9617-9bb55f67582b/.user_uploaded/media_1796717173957_7aea767a.jpg",
    [string]$ConvergenceJpg = "C:/Users/bibas/.gemini/antigravity/brain/0629f151-9ab1-471c-9617-9bb55f67582b/.user_uploaded/media_1796717308422_ac99905e.jpg"
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$assetsDir = Join-Path $root 'assets'
New-Item -ItemType Directory -Force -Path $assetsDir | Out-Null

Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @"
using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
using System.IO;

public static class BrandProcessor {
    // Renders Image 1 (G + download arrow) tightly framed inside a smooth anti-aliased rounded-square tile.
    public static Bitmap RenderAppIcon(Bitmap src, int outSize) {
        Rectangle crop = new Rectangle(511 - 340, 533 - 340, 680, 680);
        Bitmap sq = new Bitmap(outSize, outSize, PixelFormat.Format32bppArgb);
        using (Graphics g = Graphics.FromImage(sq)) {
            g.Clear(Color.Transparent);
            g.SmoothingMode = SmoothingMode.HighQuality;
            g.InterpolationMode = InterpolationMode.HighQualityBicubic;
            g.PixelOffsetMode = PixelOffsetMode.HighQuality;
            float pad = outSize * 0.02f;
            float side = outSize - pad * 2f;
            g.FillRectangle(Brushes.White, pad, pad, side, side);
            float inset = outSize * 0.075f;
            g.DrawImage(src, new RectangleF(inset, inset, outSize - inset * 2f, outSize - inset * 2f), crop, GraphicsUnit.Pixel);
        }

        float half = outSize * 0.5f;
        float boxHalf = half - outSize * 0.02f;
        float radius = outSize * 0.225f;
        float inner = boxHalf - radius;

        for (int y = 0; y < outSize; y++) {
            for (int x = 0; x < outSize; x++) {
                float dx = Math.Max(0f, Math.Abs((x + 0.5f) - half) - inner);
                float dy = Math.Max(0f, Math.Abs((y + 0.5f) - half) - inner);
                float dist = (float)Math.Sqrt(dx * dx + dy * dy) - radius;
                float alpha = Math.Max(0f, Math.Min(1f, 0.5f - dist));
                Color c = sq.GetPixel(x, y);
                int a = (int)Math.Round(alpha * 255f);
                if (dist > -1.3f && dist < 0.3f && a > 0) {
                    float rim = 1f - Math.Min(1f, Math.Abs(dist + 0.5f) / 0.9f);
                    int r = (int)Math.Round(c.R * (1f - 0.14f * rim) + 203 * (0.14f * rim));
                    int gr = (int)Math.Round(c.G * (1f - 0.14f * rim) + 213 * (0.14f * rim));
                    int b = (int)Math.Round(c.B * (1f - 0.14f * rim) + 225 * (0.14f * rim));
                    sq.SetPixel(x, y, Color.FromArgb(a, r, gr, b));
                } else {
                    sq.SetPixel(x, y, Color.FromArgb(a, c.R, c.G, c.B));
                }
            }
        }
        return sq;
    }

    // Alpha-mattes Image 2 (3-node convergence graphic) from near-white background and downscales cleanly.
    public static Bitmap RenderConvergenceMark(Bitmap src, int outW, int outH) {
        Rectangle crop = new Rectangle(206, 280, 610, 446);
        Bitmap matted = new Bitmap(crop.Width, crop.Height, PixelFormat.Format32bppArgb);
        for (int y = 0; y < crop.Height; y++) {
            for (int x = 0; x < crop.Width; x++) {
                Color c = src.GetPixel(crop.X + x, crop.Y + y);
                int minC = Math.Min(c.R, Math.Min(c.G, c.B));
                int maxC = Math.Max(c.R, Math.Max(c.G, c.B));
                int sat = maxC - minC;
                if (minC >= 247 && sat < 12) {
                    matted.SetPixel(x, y, Color.FromArgb(0, 255, 255, 255));
                } else if (minC <= 188 || sat >= 65) {
                    matted.SetPixel(x, y, Color.FromArgb(255, c.R, c.G, c.B));
                } else {
                    float a1 = (247f - minC) / (247f - 188f);
                    float a2 = sat / 65f;
                    float alpha = Math.Max(0.01f, Math.Min(1f, Math.Max(a1, a2)));
                    float bg = 254f * (1f - alpha);
                    int r = Math.Max(0, Math.Min(255, (int)Math.Round((c.R - bg) / alpha)));
                    int g = Math.Max(0, Math.Min(255, (int)Math.Round((c.G - bg) / alpha)));
                    int b = Math.Max(0, Math.Min(255, (int)Math.Round((c.B - bg) / alpha)));
                    int a = Math.Max(0, Math.Min(255, (int)Math.Round(alpha * 255f)));
                    matted.SetPixel(x, y, Color.FromArgb(a, r, g, b));
                }
            }
        }

        Bitmap outBmp = new Bitmap(outW, outH, PixelFormat.Format32bppArgb);
        using (Graphics g = Graphics.FromImage(outBmp)) {
            g.Clear(Color.Transparent);
            g.SmoothingMode = SmoothingMode.HighQuality;
            g.InterpolationMode = InterpolationMode.HighQualityBicubic;
            g.PixelOffsetMode = PixelOffsetMode.HighQuality;
            g.DrawImage(matted, new Rectangle(0, 0, outW, outH));
        }
        matted.Dispose();
        return outBmp;
    }

    public static void WriteIco(string path, int[] sizes, Bitmap logoSrc) {
        List<byte[]> pngs = new List<byte[]>();
        foreach (int sz in sizes) {
            using (Bitmap b = RenderAppIcon(logoSrc, sz))
            using (MemoryStream ms = new MemoryStream()) {
                b.Save(ms, ImageFormat.Png);
                pngs.Add(ms.ToArray());
            }
        }
        using (FileStream fs = new FileStream(path, FileMode.Create, FileAccess.Write))
        using (BinaryWriter bw = new BinaryWriter(fs)) {
            bw.Write((ushort)0);
            bw.Write((ushort)1);
            bw.Write((ushort)sizes.Length);
            int offset = 6 + sizes.Length * 16;
            for (int i = 0; i < sizes.Length; i++) {
                int sz = sizes[i];
                bw.Write((byte)(sz >= 256 ? 0 : sz));
                bw.Write((byte)(sz >= 256 ? 0 : sz));
                bw.Write((byte)0);
                bw.Write((byte)0);
                bw.Write((ushort)1);
                bw.Write((ushort)32);
                bw.Write((uint)pngs[i].Length);
                bw.Write((uint)offset);
                offset += pngs[i].Length;
            }
            foreach (byte[] p in pngs) {
                bw.Write(p);
            }
        }
    }

    public static void WriteInstallerBitmaps(Bitmap logoIcon, string headerPath, string sidebarPath) {
        // NSIS MUI2 header bitmap: 150x57 24-bit BMP
        using (Bitmap hdr = new Bitmap(150, 57, PixelFormat.Format24bppRgb))
        using (Graphics g = Graphics.FromImage(hdr)) {
            g.Clear(Color.White);
            g.SmoothingMode = SmoothingMode.HighQuality;
            g.InterpolationMode = InterpolationMode.HighQualityBicubic;
            g.DrawImage(logoIcon, new Rectangle(150 - 50, 6, 44, 44));
            hdr.Save(headerPath, ImageFormat.Bmp);
        }

        // NSIS MUI2 welcome/finish sidebar bitmap: 164x314 24-bit BMP
        using (Bitmap side = new Bitmap(164, 314, PixelFormat.Format24bppRgb))
        using (Graphics g = Graphics.FromImage(side)) {
            using (LinearGradientBrush br = new LinearGradientBrush(
                new Rectangle(0, 0, 164, 314),
                Color.FromArgb(245, 248, 255),
                Color.FromArgb(232, 239, 253),
                LinearGradientMode.Vertical)) {
                g.FillRectangle(br, 0, 0, 164, 314);
            }
            g.SmoothingMode = SmoothingMode.HighQuality;
            g.InterpolationMode = InterpolationMode.HighQualityBicubic;
            g.DrawImage(logoIcon, new Rectangle((164 - 108) / 2, 76, 108, 108));
            side.Save(sidebarPath, ImageFormat.Bmp);
        }
    }
}
"@

$logoBmp = [System.Drawing.Bitmap]::FromFile($LogoJpg)
$convBmp = [System.Drawing.Bitmap]::FromFile($ConvergenceJpg)

try {
    $appLogo = [BrandProcessor]::RenderAppIcon($logoBmp, 256)
    $appLogoPath = Join-Path $assetsDir 'app-logo.png'
    $appLogo.Save($appLogoPath, [System.Drawing.Imaging.ImageFormat]::Png)

    $icoPath = Join-Path $assetsDir 'app-icon.ico'
    [BrandProcessor]::WriteIco($icoPath, @(16, 24, 32, 48, 64, 128, 256), $logoBmp)

    $hdrBmpPath = Join-Path $assetsDir 'installer-header.bmp'
    $sideBmpPath = Join-Path $assetsDir 'installer-sidebar.bmp'
    [BrandProcessor]::WriteInstallerBitmaps($appLogo, $hdrBmpPath, $sideBmpPath)

    # 256x186 high-res and 68x50 (~2.25x of 30x22 logical pt) pre-filtered UI texture for OpenGL linear sampling
    $convOut = [BrandProcessor]::RenderConvergenceMark($convBmp, 256, 186)
    $convPath = Join-Path $assetsDir 'convergence-mark.png'
    $convOut.Save($convPath, [System.Drawing.Imaging.ImageFormat]::Png)

    $convUi = [BrandProcessor]::RenderConvergenceMark($convBmp, 68, 50)
    $convUiPath = Join-Path $assetsDir 'convergence-mark-ui.png'
    $convUi.Save($convUiPath, [System.Drawing.Imaging.ImageFormat]::Png)

    # Update assets/gravix-logo.svg with embedded base64 of the 256x256 app-logo.png
    $b64 = [Convert]::ToBase64String([IO.File]::ReadAllBytes($appLogoPath))
    $svg = @"
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256" width="256" height="256" role="img" aria-label="Gravix Downloader logo">
  <image href="data:image/png;base64,$b64" x="0" y="0" width="256" height="256" />
</svg>
"@
    Set-Content -Path (Join-Path $assetsDir 'gravix-logo.svg') -Value $svg -Encoding UTF8

    $convUi.Dispose()
    $convOut.Dispose()
    $appLogo.Dispose()
} finally {
    $logoBmp.Dispose()
    $convBmp.Dispose()
}

Get-ChildItem $assetsDir | Select-Object Name, Length

#include <CoreFoundation/CoreFoundation.h>
#include <CoreGraphics/CoreGraphics.h>
#include <ImageIO/ImageIO.h>
#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>
#include <string.h>
#include <math.h>

static CFURLRef rex_url(const char *path) {
    if (path == NULL) return NULL;
    size_t len = strlen(path);
    if (len == 0) return NULL;
    return CFURLCreateFromFileSystemRepresentation(
        kCFAllocatorDefault, (const UInt8 *)path, (CFIndex)len, false);
}

static int rex_number(CFDictionaryRef props, CFStringRef key, int64_t *out) {
    if (props == NULL || key == NULL) return 0;
    CFTypeRef value = CFDictionaryGetValue(props, key);
    if (value == NULL || CFGetTypeID(value) != CFNumberGetTypeID()) return 0;
    return CFNumberGetValue((CFNumberRef)value, kCFNumberSInt64Type, out) ? 1 : 0;
}

static uint64_t rex_pack(uint32_t w, uint32_t h) {
    return ((uint64_t)w << 32) | (uint64_t)h;
}

static void rex_unpremultiply(uint8_t *pixels, size_t count) {
    for (size_t i = 0; i < count; i++) {
        uint8_t *px = pixels + i * 4;
        uint8_t a = px[3];
        if (a == 255) continue;
        if (a == 0) {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            continue;
        }
        uint32_t alpha = (uint32_t)a;
        uint32_t half = alpha / 2;
        uint32_t r = ((uint32_t)px[0] * 255 + half) / alpha;
        uint32_t g = ((uint32_t)px[1] * 255 + half) / alpha;
        uint32_t b = ((uint32_t)px[2] * 255 + half) / alpha;
        px[0] = (uint8_t)(r > 255 ? 255 : r);
        px[1] = (uint8_t)(g > 255 ? 255 : g);
        px[2] = (uint8_t)(b > 255 ? 255 : b);
    }
}

static CGContextRef rex_bitmap(uint8_t *out, size_t w, size_t h) {
    CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    if (space == NULL) space = CGColorSpaceCreateDeviceRGB();
    if (space == NULL) return NULL;
    uint32_t info = kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big;
    CGContextRef ctx = CGBitmapContextCreate(out, w, h, 8, w * 4, space, info);
    CGColorSpaceRelease(space);
    return ctx;
}

uint64_t rex_probe(const char *path) {
    CFURLRef url = rex_url(path);
    if (url == NULL) return 0;
    CGImageSourceRef source = CGImageSourceCreateWithURL(url, NULL);
    CFRelease(url);
    if (source == NULL) return 0;
    CFDictionaryRef props = CGImageSourceCopyPropertiesAtIndex(source, 0, NULL);
    CFRelease(source);
    if (props == NULL) return 0;
    int64_t w = 0, h = 0, orientation = 1;
    int has_w = rex_number(props, kCGImagePropertyPixelWidth, &w);
    int has_h = rex_number(props, kCGImagePropertyPixelHeight, &h);
    if (!rex_number(props, kCGImagePropertyOrientation, &orientation)) orientation = 1;
    CFRelease(props);
    if (!has_w || !has_h || w <= 0 || h <= 0) return 0;
    if (w > (int64_t)UINT32_MAX || h > (int64_t)UINT32_MAX) return 0;
    if (orientation >= 5 && orientation <= 8) {
        int64_t t = w;
        w = h;
        h = t;
    }
    return rex_pack((uint32_t)w, (uint32_t)h);
}

uint64_t rex_decode(const char *path, uint32_t max_edge, uint8_t *out, size_t out_len) {
    if (out == NULL || max_edge == 0) return 0;
    CFURLRef url = rex_url(path);
    if (url == NULL) return 0;
    CGImageSourceRef source = CGImageSourceCreateWithURL(url, NULL);
    CFRelease(url);
    if (source == NULL) return 0;

    int32_t edge = (int32_t)max_edge;
    CFNumberRef max_num = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &edge);
    if (max_num == NULL) {
        CFRelease(source);
        return 0;
    }
    const void *keys[4] = {
        kCGImageSourceCreateThumbnailFromImageAlways,
        kCGImageSourceThumbnailMaxPixelSize,
        kCGImageSourceCreateThumbnailWithTransform,
        kCGImageSourceShouldCacheImmediately,
    };
    const void *values[4] = {
        kCFBooleanTrue,
        max_num,
        kCFBooleanTrue,
        kCFBooleanTrue,
    };
    CFDictionaryRef options = CFDictionaryCreate(
        kCFAllocatorDefault, keys, values, 4,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
    CGImageRef image = CGImageSourceCreateThumbnailAtIndex(source, 0, options);
    if (options != NULL) CFRelease(options);
    CFRelease(max_num);
    CFRelease(source);
    if (image == NULL) return 0;

    size_t w = CGImageGetWidth(image);
    size_t h = CGImageGetHeight(image);
    if (w == 0 || h == 0 || w > UINT32_MAX || h > UINT32_MAX) {
        CGImageRelease(image);
        return 0;
    }
    if (w > SIZE_MAX / h || w * h > SIZE_MAX / 4) {
        CGImageRelease(image);
        return 0;
    }
    size_t need = w * h * 4;
    if (need > out_len) {
        CGImageRelease(image);
        return 0;
    }
    CGContextRef ctx = rex_bitmap(out, w, h);
    if (ctx == NULL) {
        CGImageRelease(image);
        return 0;
    }
    CGContextClearRect(ctx, CGRectMake(0, 0, (CGFloat)w, (CGFloat)h));
    CGContextSetBlendMode(ctx, kCGBlendModeCopy);
    CGContextSetInterpolationQuality(ctx, kCGInterpolationHigh);
    CGContextDrawImage(ctx, CGRectMake(0, 0, (CGFloat)w, (CGFloat)h), image);
    CGContextRelease(ctx);
    CGImageRelease(image);
    rex_unpremultiply(out, w * h);
    return rex_pack((uint32_t)w, (uint32_t)h);
}

static uint16_t rex_pdf_rotation(int angle) {
    int r = angle % 360;
    if (r < 0) r += 360;
    r = ((r + 45) / 90) % 4;
    return (uint16_t)(r * 90);
}

uint64_t rex_pdf_page(const char *path, uint32_t max_edge, uint8_t *out, size_t out_len) {
    if (out == NULL || max_edge == 0 || max_edge > 4096) return 0;
    CFURLRef url = rex_url(path);
    if (url == NULL) return 0;
    CGPDFDocumentRef doc = CGPDFDocumentCreateWithURL(url);
    CFRelease(url);
    if (doc == NULL) return 0;
    if (CGPDFDocumentIsEncrypted(doc) && !CGPDFDocumentIsUnlocked(doc)) {
        if (!CGPDFDocumentUnlockWithPassword(doc, "")) {
            CGPDFDocumentRelease(doc);
            return 0;
        }
    }
    if (CGPDFDocumentGetNumberOfPages(doc) < 1) {
        CGPDFDocumentRelease(doc);
        return 0;
    }
    CGPDFPageRef page = CGPDFDocumentGetPage(doc, 1);
    if (page == NULL) {
        CGPDFDocumentRelease(doc);
        return 0;
    }
    CGRect crop = CGPDFPageGetBoxRect(page, kCGPDFCropBox);
    int rotation_deg = CGPDFPageGetRotationAngle(page);
    double x0 = crop.origin.x;
    double y0 = crop.origin.y;
    double cw = crop.size.width;
    double ch = crop.size.height;
    if (!isfinite(x0) || !isfinite(y0) || !isfinite(cw) || !isfinite(ch)
        || cw <= 0.0 || ch <= 0.0 || !isfinite(x0 + cw) || !isfinite(y0 + ch)) {
        CGPDFDocumentRelease(doc);
        return 0;
    }
    uint16_t rot = rex_pdf_rotation(rotation_deg);
    double eff_w = (rot == 90 || rot == 270) ? ch : cw;
    double eff_h = (rot == 90 || rot == 270) ? cw : ch;
    double max_f = (double)max_edge;
    uint32_t out_w = 0;
    uint32_t out_h = 0;
    if (eff_w >= eff_h) {
        double ratio = eff_h / eff_w;
        if (!isfinite(ratio)) {
            CGPDFDocumentRelease(doc);
            return 0;
        }
        double hval = round(max_f * ratio);
        if (hval < 1.0) hval = 1.0;
        if (hval > max_f) hval = max_f;
        out_w = max_edge;
        out_h = (uint32_t)hval;
    } else {
        double ratio = eff_w / eff_h;
        if (!isfinite(ratio)) {
            CGPDFDocumentRelease(doc);
            return 0;
        }
        double wval = round(max_f * ratio);
        if (wval < 1.0) wval = 1.0;
        if (wval > max_f) wval = max_f;
        out_w = (uint32_t)wval;
        out_h = max_edge;
    }
    if (out_w == 0 || out_h == 0) {
        CGPDFDocumentRelease(doc);
        return 0;
    }
    uint64_t pixels = (uint64_t)out_w * (uint64_t)out_h;
    if (pixels == 0 || pixels > (uint64_t)max_edge * (uint64_t)max_edge
        || pixels > (uint64_t)(out_len / 4)) {
        CGPDFDocumentRelease(doc);
        return 0;
    }
    double sx = (double)out_w / eff_w;
    double sy = (double)out_h / eff_h;
    double a, b, c, d, tx, ty;
    switch (rot) {
        case 90:
            a = 0.0; b = -sy; c = sx; d = 0.0;
            tx = -sx * y0; ty = sy * (x0 + cw);
            break;
        case 180:
            a = -sx; b = 0.0; c = 0.0; d = -sy;
            tx = sx * (x0 + cw); ty = sy * (y0 + ch);
            break;
        case 270:
            a = 0.0; b = sy; c = -sx; d = 0.0;
            tx = sx * (y0 + ch); ty = -sy * x0;
            break;
        default:
            a = sx; b = 0.0; c = 0.0; d = sy;
            tx = -sx * x0; ty = -sy * y0;
            break;
    }
    if (!isfinite(a) || !isfinite(b) || !isfinite(c) || !isfinite(d)
        || !isfinite(tx) || !isfinite(ty)) {
        CGPDFDocumentRelease(doc);
        return 0;
    }
    CGContextRef ctx = rex_bitmap(out, (size_t)out_w, (size_t)out_h);
    if (ctx == NULL) {
        CGPDFDocumentRelease(doc);
        return 0;
    }
    CGRect target = CGRectMake(0, 0, (CGFloat)out_w, (CGFloat)out_h);
    CGContextSetRGBFillColor(ctx, 1.0, 1.0, 1.0, 1.0);
    CGContextFillRect(ctx, target);
    CGContextSaveGState(ctx);
    CGContextClipToRect(ctx, target);
    CGAffineTransform transform = CGAffineTransformMake(
        (CGFloat)a, (CGFloat)b, (CGFloat)c, (CGFloat)d, (CGFloat)tx, (CGFloat)ty);
    CGContextConcatCTM(ctx, transform);
    CGContextClipToRect(ctx, crop);
    CGContextSetInterpolationQuality(ctx, kCGInterpolationHigh);
    CGContextDrawPDFPage(ctx, page);
    CGContextRestoreGState(ctx);
    CGContextRelease(ctx);
    CGPDFDocumentRelease(doc);
    rex_unpremultiply(out, (size_t)pixels);
    return rex_pack(out_w, out_h);
}

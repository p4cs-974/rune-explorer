#import <Foundation/Foundation.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

int32_t rex_trash(const char *path, char *out, size_t out_len) {
    @autoreleasepool {
        if (out == NULL || out_len == 0) {
            return -1;
        }
        out[0] = '\0';
        NSString *p = [NSString stringWithUTF8String:path];
        if (p == nil) {
            snprintf(out, out_len, "%s", "invalid path");
            return -1;
        }
        NSURL *url = [NSURL fileURLWithPath:p];
        NSURL *resulting = nil;
        NSError *error = nil;
        BOOL ok = [[NSFileManager defaultManager] trashItemAtURL:url
                                               resultingItemURL:&resulting
                                                          error:&error];
        if (ok && resulting != nil && resulting.path != nil) {
            const char *trashed = resulting.path.UTF8String;
            if (trashed == NULL) {
                snprintf(out, out_len, "%s", "trashed URL has no path");
                return -1;
            }
            if (strlen(trashed) >= out_len) {
                snprintf(out, out_len, "%s", "trashed path too long");
                return -1;
            }
            strcpy(out, trashed);
            return 0;
        }
        const char *msg = error != nil ? error.localizedDescription.UTF8String : NULL;
        snprintf(out, out_len, "%s", msg != NULL ? msg : "trash failed");
        return -1;
    }
}

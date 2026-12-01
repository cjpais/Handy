// The WindowServer registers nonactivation when a panel is initialized.
// Keep Tauri's registered window for webview IPC and geometry, and put its
// view in a panel created with the correct style from its first frame.
#import <Cocoa/Cocoa.h>
#import <objc/runtime.h>

@interface HandyRecordingPanel : NSPanel
- (void)matchOwner:(NSNotification *)notification;
@end
@implementation HandyRecordingPanel
- (BOOL)canBecomeKeyWindow { return NO; }
- (BOOL)canBecomeMainWindow { return NO; }
- (void)matchOwner:(NSNotification *)notification {
    NSWindow *owner = notification.object;
    [self setFrame:owner.frame display:YES];
}
@end

static char panelKey;

void handy_show_recording_panel(NSWindow *owner) {
    HandyRecordingPanel *panel = objc_getAssociatedObject(owner, &panelKey);
    if (!panel) {
        // Wry installs its WKWebView under a Tauri-owned content view.
        // Keep that parent in its original window for Tauri's native handles.
        NSView *webview = nil;
        for (NSView *child in owner.contentView.subviews) {
            if ([child isKindOfClass:NSClassFromString(@"WKWebView")]) {
                webview = child;
                break;
            }
        }
        if (!webview) { NSLog(@"Handy recording webview unavailable"); return; }
        panel = [[HandyRecordingPanel alloc] initWithContentRect:owner.frame
            styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
            backing:NSBackingStoreBuffered defer:NO];
        panel.floatingPanel = YES;
        panel.hidesOnDeactivate = NO;
        panel.level = NSStatusWindowLevel;
        panel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces |
                                   NSWindowCollectionBehaviorFullScreenAuxiliary;
        panel.backgroundColor = NSColor.clearColor;
        panel.opaque = NO;
        panel.hasShadow = NO;
        [webview removeFromSuperview];
        panel.contentView = webview;
        objc_setAssociatedObject(owner, &panelKey, panel, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
        for (NSNotificationName name in @[NSWindowDidMoveNotification, NSWindowDidResizeNotification]) {
            [NSNotificationCenter.defaultCenter addObserver:panel selector:@selector(matchOwner:)
                name:name object:owner];
        }
    }
    [panel setFrame:owner.frame display:YES];
    [panel orderFrontRegardless];
}

void handy_hide_recording_panel(NSWindow *owner) {
    HandyRecordingPanel *panel = objc_getAssociatedObject(owner, &panelKey);
    [panel orderOut:nil];
}

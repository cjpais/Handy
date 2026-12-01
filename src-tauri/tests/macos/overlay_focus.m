// Run in a logged-in macOS desktop session from the repository root:
// clang -fobjc-arc -framework Cocoa -framework WebKit src-tauri/native/overlay_panel.m src-tauri/tests/macos/overlay_focus.m -o /tmp/handy-focus && /tmp/handy-focus
#import <Cocoa/Cocoa.h>
#import <WebKit/WebKit.h>
#include <assert.h>

extern void handy_show_recording_panel(NSWindow *owner);
extern void handy_hide_recording_panel(NSWindow *owner);

static void runLoopTurn(void) {
    [NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.1]];
}

static void waitForTitle(WKWebView *web, NSString *title) {
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:5];
    while (![web.title isEqualToString:title] && deadline.timeIntervalSinceNow > 0)
        runLoopTurn();
    assert([web.title isEqualToString:title]);
}

int main(void) {
    @autoreleasepool {
        [NSApplication.sharedApplication setActivationPolicy:NSApplicationActivationPolicyAccessory];
        NSRect frame = NSMakeRect(20, 60, 266, 50);
        NSWindow *settings = [[NSWindow alloc] initWithContentRect:frame styleMask:NSWindowStyleMaskTitled
            backing:NSBackingStoreBuffered defer:NO];
        [settings orderBack:nil];
        NSWindow *owner = [[NSWindow alloc] initWithContentRect:frame styleMask:NSWindowStyleMaskBorderless
            backing:NSBackingStoreBuffered defer:NO];
        WKWebView *web = [[WKWebView alloc] initWithFrame:owner.contentView.bounds];
        [owner.contentView addSubview:web];
        [web loadHTMLString:@"<title>ready</title><button style='position:fixed;inset:0' "
                             "onclick='document.title=this.textContent'>Selected</button>" baseURL:nil];

        pid_t editor = NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier;
        assert(editor != NSProcessInfo.processInfo.processIdentifier);
        handy_show_recording_panel(owner);
        NSWindow *panel = web.window;
        assert(panel && panel != owner && panel.isVisible && settings.isVisible && !owner.isVisible);
        assert((panel.styleMask & NSWindowStyleMaskNonactivatingPanel) != 0);
        assert(!panel.canBecomeKeyWindow && !panel.canBecomeMainWindow);
        [owner setFrame:NSMakeRect(20, 60, 266, 256) display:NO];
        runLoopTurn();
        assert(NSEqualRects(panel.frame, owner.frame));
        waitForTitle(web, @"ready");

        // Dispatch only to this test's window. No system-wide event injection or AX permission.
        for (NSNumber *type in @[@(NSEventTypeLeftMouseDown), @(NSEventTypeLeftMouseUp)]) {
            NSEvent *click = [NSEvent mouseEventWithType:type.integerValue location:NSMakePoint(40, 20)
                modifierFlags:0 timestamp:NSProcessInfo.processInfo.systemUptime windowNumber:panel.windowNumber
                context:nil eventNumber:1 clickCount:1 pressure:1];
            [panel sendEvent:click];
        }
        waitForTitle(web, @"Selected");
        assert(NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier == editor);
        handy_hide_recording_panel(owner);
        assert(!panel.isVisible && settings.isVisible);
        handy_show_recording_panel(owner);
        assert(web.window == panel && panel.isVisible);
        assert(NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier == editor);
        handy_hide_recording_panel(owner);
        [settings orderOut:nil];
    }
    return 0;
}

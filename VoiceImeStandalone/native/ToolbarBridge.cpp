#include "Common.h"
#include "VoiceToolbar.h"
#include <algorithm>

namespace {
using ToolbarCallback = void (WINAPI*)(int, int, void*);
// Callback (kind, value, context): 1 toggle, 3 settings,
// 4 history consent (0/1), 5 open usage, 6 open language/translation.
constexpr UINT BridgeUpdate  = WM_APP + 0x591;
constexpr UINT BridgeClose   = WM_APP + 0x592;
constexpr UINT BridgeHistory = WM_APP + 0x593;
class ToolbarBridge;
std::mutex bridgesMutex;
std::vector<ToolbarBridge*> bridges;

class ToolbarBridge final {
    std::atomic<ULONG> refs{1};
    HMODULE module{};
    DWORD thread = GetCurrentThreadId();
    HWND dispatcher{};
    std::wstring windowClass;
    bool registered = false, closing = false, running = false;
    VoiceToolbar toolbar;
    ToolbarCallback callback;
    void* context;
    std::mutex updateMutex;
    struct { bool visible = false; int state = 0; bool stopped = false, error = false; } update;
    bool updatePosted = false;
    struct { bool enabled = false, available = false; } history;
    bool historyPosted = false;

    void Notify(int event, int value) noexcept {
        if (closing || !callback) return;
        AddRef();
        try { callback(event, value, context); } catch (...) { }
        Release();
    }

    static LRESULT CALLBACK WindowProc(HWND hwnd, UINT msg, WPARAM w, LPARAM l) {
        auto* self = reinterpret_cast<ToolbarBridge*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
        if (msg == WM_NCCREATE) {
            self = static_cast<ToolbarBridge*>(reinterpret_cast<CREATESTRUCTW*>(l)->lpCreateParams);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(self));
        }
        if (self && msg == BridgeClose) { self->closing = true; return 0; }
        if (self && msg == BridgeHistory) {
            decltype(self->history) next;
            { std::lock_guard<std::mutex> guard(self->updateMutex); next = self->history; self->historyPosted = false; }
            if (!self->closing) self->toolbar.SetHistory(next.enabled, next.available);
            return 0;
        }
        if (self && msg == BridgeUpdate) {
            decltype(self->update) next;
            { std::lock_guard<std::mutex> guard(self->updateMutex); next = self->update; self->updatePosted = false; }
            if (!self->closing) {
                self->toolbar.SetEligible(next.visible);
                self->toolbar.SetState(static_cast<VoiceToolbarState>(next.state), next.stopped, next.error);
            }
            return 0;
        }
        if (msg == WM_NCDESTROY) SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        return DefWindowProcW(hwnd, msg, w, l);
    }

public:
    ToolbarBridge(ToolbarCallback cb, void* ctx, HMODULE m) : module(m), callback(cb), context(ctx) { ++ModuleObjects; }
    ~ToolbarBridge() { --ModuleObjects; }
    HMODULE Module() const { return module; }

    ULONG AddRef() { return ++refs; }
    ULONG Release() { ULONG n = --refs; if (!n) delete this; return n; }

    bool Create() {
        APTTYPE apartment{}; APTTYPEQUALIFIER qualifier{};
        if (FAILED(CoGetApartmentType(&apartment, &qualifier)) ||
            (apartment != APTTYPE_STA && apartment != APTTYPE_MAINSTA)) return false;
        windowClass = L"TrueFluentVoiceImeStandalone.ToolbarBridge." + std::to_wstring(reinterpret_cast<uintptr_t>(this));
        WNDCLASSW cls{}; cls.hInstance = ModuleInstance; cls.lpfnWndProc = WindowProc; cls.lpszClassName = windowClass.c_str();
        if (!RegisterClassW(&cls)) return false;
        registered = true;
        dispatcher = CreateWindowExW(0, cls.lpszClassName, L"", 0, 0, 0, 0, 0, HWND_MESSAGE, nullptr, ModuleInstance, this);
        // Presentation only: a background STA can see a different active TSF profile
        // from the actual foreground editor. Only the authenticated host can show us.
        return dispatcher && toolbar.Create(ModuleInstance,
            [](void* ctx) { auto* self = static_cast<ToolbarBridge*>(ctx); self->Notify(1, 0); },
            this,
            [](void* ctx) { auto* self = static_cast<ToolbarBridge*>(ctx); self->Notify(3, 0); },
            [](void* ctx, bool enabled) { auto* self = static_cast<ToolbarBridge*>(ctx); self->Notify(4, enabled ? 1 : 0); },
            [](void* ctx) { auto* self = static_cast<ToolbarBridge*>(ctx); self->Notify(5, 0); },
            [](void* ctx) { auto* self = static_cast<ToolbarBridge*>(ctx); self->Notify(6, 0); });
    }

    void Cleanup() {
        closing = true; callback = nullptr;
        toolbar.Destroy();
        {
            std::lock_guard<std::mutex> guard(updateMutex);
            if (dispatcher) DestroyWindow(dispatcher);
            dispatcher = nullptr;
        }
        if (registered) UnregisterClassW(windowClass.c_str(), ModuleInstance);
        registered = false;
    }

    void Update(BOOL visible, int state, BOOL stopped, BOOL error) {
        if (state < 0 || state > 2) return;
        std::lock_guard<std::mutex> guard(updateMutex);
        update = {visible != FALSE, state, stopped != FALSE, error != FALSE};
        if (dispatcher && !updatePosted) updatePosted = PostMessageW(dispatcher, BridgeUpdate, 0, 0) != FALSE;
    }

    void Close() {
        std::lock_guard<std::mutex> guard(updateMutex);
        if (dispatcher) PostMessageW(dispatcher, BridgeClose, 0, 0);
    }

    void SetHistory(BOOL enabled, BOOL available) {
        std::lock_guard<std::mutex> guard(updateMutex);
        history = {enabled != FALSE, available != FALSE};
        if (dispatcher && !historyPosted) historyPosted = PostMessageW(dispatcher, BridgeHistory, 0, 0) != FALSE;
    }

    int Run() {
        if (GetCurrentThreadId() != thread || running) return -1;
        running = true;
        MSG msg{}; int result = 0;
        while (!closing) {
            const BOOL received = GetMessageW(&msg, nullptr, 0, 0);
            if (received <= 0) { result = received < 0 ? -1 : static_cast<int>(msg.wParam); break; }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        return result;
    }

    bool CanRun() const { return thread == GetCurrentThreadId() && !running; }
};

ToolbarBridge* Acquire(void* handle) {
    std::lock_guard<std::mutex> guard(bridgesMutex);
    auto found = std::find(bridges.begin(), bridges.end(), handle);
    if (found == bridges.end()) return nullptr;
    (*found)->AddRef();
    return *found;
}
}

extern "C" void* WINAPI VoiceImeToolbarCreate(ToolbarCallback callback, void* context) noexcept {
    HMODULE module{};
    if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
        reinterpret_cast<LPCWSTR>(&VoiceImeToolbarCreate), &module)) return nullptr;
    ToolbarBridge* bridge = nullptr;
    try {
        bridge = new ToolbarBridge(callback, context, module);
        if (bridge->Create()) {
            std::lock_guard<std::mutex> guard(bridgesMutex);
            bridges.push_back(bridge);
            return bridge;
        }
    } catch (...) { }
    if (bridge) { bridge->Cleanup(); bridge->Release(); }
    FreeLibrary(module);
    return nullptr;
}

extern "C" void WINAPI VoiceImeToolbarUpdate(void* handle, BOOL visible, int state, BOOL stopped, BOOL error) noexcept {
    auto* bridge = Acquire(handle);
    if (!bridge) return;
    try { bridge->Update(visible, state, stopped, error); } catch (...) { }
    bridge->Release();
}

extern "C" int WINAPI VoiceImeToolbarRun(void* handle) noexcept {
    auto* bridge = Acquire(handle);
    if (!bridge) return -1;
    if (!bridge->CanRun()) { bridge->Release(); return -1; }
    int result = -1;
    try { result = bridge->Run(); } catch (...) { }
    bridge->Cleanup();
    {
        std::lock_guard<std::mutex> guard(bridgesMutex);
        auto found = std::find(bridges.begin(), bridges.end(), bridge);
        if (found != bridges.end()) { bridges.erase(found); bridge->Release(); }
    }
    HMODULE module = bridge->Module();
    bridge->Release();
    FreeLibrary(module);
    return result;
}

extern "C" void WINAPI VoiceImeToolbarSetHistory(void* handle, BOOL enabled, BOOL available) noexcept {
    auto* bridge = Acquire(handle);
    if (!bridge) return;
    try { bridge->SetHistory(enabled, available); } catch (...) { }
    bridge->Release();
}

extern "C" void WINAPI VoiceImeToolbarClose(void* handle) noexcept {
    auto* bridge = Acquire(handle);
    if (!bridge) return;
    bridge->Close();
    bridge->Release();
}

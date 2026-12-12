// Windows process-loopback adapter. All COM objects live on a capture/list worker.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <tlhelp32.h>
#include <mmdeviceapi.h>
#include <audioclient.h>
#include <audioclientactivationparams.h>
#include <audiopolicy.h>
#include <wrl.h>
#include <propidl.h>
#include <cstdint>
#include <cwchar>
#include <unordered_map>
#include <unordered_set>

using Microsoft::WRL::ComPtr;
using Microsoft::WRL::FtmBase;
using Microsoft::WRL::Make;
using Microsoft::WRL::RuntimeClass;
using Microsoft::WRL::RuntimeClassFlags;
using Microsoft::WRL::ClassicCom;

namespace {
struct Handle {
    HANDLE value;
    explicit Handle(HANDLE h) : value(h) {}
    ~Handle() { if (value && value != INVALID_HANDLE_VALUE) CloseHandle(value); }
    Handle(const Handle&) = delete;
    Handle& operator=(const Handle&) = delete;
    bool valid() const { return value && value != INVALID_HANDLE_VALUE; }
};
struct ComApartment {
    HRESULT status = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    ~ComApartment() { if (SUCCEEDED(status)) CoUninitialize(); }
};
using ListCallback = void (*)(void*, uint32_t, uint64_t, const wchar_t*, size_t);
using CancelCallback = int (*)(void*);
using ReadyCallback = int (*)(void*);
using PcmCallback = int (*)(void*, const int16_t*, uint32_t);

const HRESULT source_changed = HRESULT_FROM_WIN32(ERROR_NOT_FOUND);

bool supported() {
    // RtlGetVersion does not depend on the application's compatibility manifest.
    using VersionFn = LONG (WINAPI*)(OSVERSIONINFOW*);
    auto module = GetModuleHandleW(L"ntdll.dll");
    if (!module) return false;
    auto version = reinterpret_cast<VersionFn>(GetProcAddress(module, "RtlGetVersion"));
    OSVERSIONINFOW info{};
    info.dwOSVersionInfoSize = sizeof(info);
    return version && version(&info) == 0 &&
        (info.dwMajorVersion > 10 || (info.dwMajorVersion == 10 && info.dwBuildNumber >= 20348));
}

uint64_t birth(HANDLE process) {
    FILETIME created{}, exited{}, kernel{}, user{};
    if (!GetProcessTimes(process, &created, &exited, &kernel, &user)) return 0;
    return (uint64_t(created.dwHighDateTime) << 32) | created.dwLowDateTime;
}

struct ProcessTree {
    std::unordered_map<DWORD, DWORD> parents;
    std::unordered_set<DWORD> postline;
    bool load() {
        Handle snapshot(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0));
        if (!snapshot.valid()) return false;
        PROCESSENTRY32W entry{};
        entry.dwSize = sizeof(entry);
        if (!Process32FirstW(snapshot.value, &entry)) return false;
        do {
            parents.emplace(entry.th32ProcessID, entry.th32ParentProcessID);
            if (_wcsnicmp(entry.szExeFile, L"postline", 8) == 0)
                postline.insert(entry.th32ProcessID);
        } while (Process32NextW(snapshot.value, &entry));
        if (GetLastError() != ERROR_NO_MORE_FILES) return false;
        postline.insert(GetCurrentProcessId());
        return true;
    }
    bool ancestor(DWORD root, DWORD child) const {
        // Bound traversal even with PID reuse or malformed parent chains.
        for (size_t i = 0; child && i <= parents.size(); ++i) {
            if (root == child) return true;
            auto it = parents.find(child);
            if (it == parents.end() || it->second == child) return false;
            child = it->second;
        }
        return false;
    }
    bool allowed(DWORD pid) const {
        if (!pid || !parents.count(pid)) return false;
        for (auto own : postline) {
            if (ancestor(pid, own) || ancestor(own, pid)) return false;
        }
        return true;
    }
};

// The completion handler owns both the event and the activation parameters.
// A late completion after cancellation cannot access the caller's stack.
class Activation final : public RuntimeClass<RuntimeClassFlags<ClassicCom>,
    FtmBase, IActivateAudioInterfaceCompletionHandler> {
public:
    Handle done{CreateEventW(nullptr, TRUE, FALSE, nullptr)};
    AUDIOCLIENT_ACTIVATION_PARAMS parameters{};
    PROPVARIANT variant{};
    HRESULT status = E_PENDING;
    ComPtr<IAudioClient> client;
    void configure(DWORD pid, bool exclude) {
        parameters.ActivationType = AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK;
        parameters.ProcessLoopbackParams.TargetProcessId = pid;
        parameters.ProcessLoopbackParams.ProcessLoopbackMode = exclude
            ? PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE : PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE;
        variant.vt = VT_BLOB;
        variant.blob.cbSize = sizeof(parameters);
        variant.blob.pBlobData = reinterpret_cast<BYTE*>(&parameters);
    }
    STDMETHOD(ActivateCompleted)(IActivateAudioInterfaceAsyncOperation* operation) override {
        HRESULT result = E_FAIL;
        ComPtr<IUnknown> object;
        status = operation->GetActivateResult(&result, object.GetAddressOf());
        if (SUCCEEDED(status)) status = result;
        if (SUCCEEDED(status)) status = object.Get() ? object.As(&client) : E_POINTER;
        SetEvent(done.value);
        return S_OK;
    }
};

HRESULT list_sources(void* context, ListCallback callback) {
    if (!supported()) return HRESULT_FROM_WIN32(ERROR_OLD_WIN_VERSION);
    ComApartment apartment;
    if (FAILED(apartment.status)) return apartment.status;
    ProcessTree tree;
    if (!tree.load()) return E_FAIL;
    ComPtr<IMMDeviceEnumerator> enumerator;
    HRESULT hr = CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL,
        IID_PPV_ARGS(enumerator.GetAddressOf()));
    if (FAILED(hr)) return hr;
    ComPtr<IMMDeviceCollection> devices;
    hr = enumerator->EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE, devices.GetAddressOf());
    if (FAILED(hr)) return hr;
    UINT count = 0;
    if (FAILED(hr = devices->GetCount(&count))) return hr;
    std::unordered_set<DWORD> seen;
    for (UINT i = 0; i < count; ++i) {
        ComPtr<IMMDevice> device;
        ComPtr<IAudioSessionManager2> manager;
        ComPtr<IAudioSessionEnumerator> sessions;
        int session_count = 0;
        if (FAILED(devices->Item(i, device.GetAddressOf())) ||
            FAILED(device->Activate(__uuidof(IAudioSessionManager2), CLSCTX_ALL, nullptr,
                reinterpret_cast<void**>(manager.GetAddressOf()))) ||
            FAILED(manager->GetSessionEnumerator(sessions.GetAddressOf())) ||
            FAILED(sessions->GetCount(&session_count))) continue;
        for (int j = 0; j < session_count; ++j) {
            ComPtr<IAudioSessionControl> control;
            ComPtr<IAudioSessionControl2> session;
            AudioSessionState state{};
            DWORD pid = 0;
            if (FAILED(sessions->GetSession(j, control.GetAddressOf())) ||
                FAILED(control.As(&session)) || FAILED(session->GetState(&state)) ||
                state == AudioSessionStateExpired || session->IsSystemSoundsSession() == S_OK ||
                session->GetProcessId(&pid) != S_OK || !tree.allowed(pid) || seen.count(pid)) continue;
            Handle process(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, FALSE, pid));
            if (!process.valid() || WaitForSingleObject(process.value, 0) != WAIT_TIMEOUT) continue;
            const auto created = birth(process.value);
            wchar_t path[32768];
            DWORD length = static_cast<DWORD>(sizeof(path) / sizeof(*path));
            if (!created || !QueryFullProcessImageNameW(process.value, 0, path, &length)) continue;
            const wchar_t* name = wcsrchr(path, L'\\');
            name = name ? name + 1 : path;
            if (_wcsnicmp(name, L"postline", 8) == 0) continue;
            seen.insert(pid);
            callback(context, pid, created, name, wcslen(name));
        }
    }
    return S_OK;
}

HRESULT capture(DWORD pid, uint64_t created, void* context, CancelCallback cancelled,
    ReadyCallback ready, PcmCallback pcm) {
    if (!supported()) return HRESULT_FROM_WIN32(ERROR_OLD_WIN_VERSION);
    ComApartment apartment;
    if (FAILED(apartment.status)) return apartment.status;
    // A zero PID and birth identify explicit system playback mode from Rust.
    // Exclude the current Postline process tree, never the default endpoint mix.
    const bool system_audio = pid == 0 && created == 0;
    if (system_audio) pid = GetCurrentProcessId();
    Handle process(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, FALSE, pid));
    auto valid = [&]() {
        if (system_audio) return process.valid() && pid == GetCurrentProcessId();
        ProcessTree tree;
        return process.valid() && created && birth(process.value) == created &&
            WaitForSingleObject(process.value, 0) == WAIT_TIMEOUT && tree.load() && tree.allowed(pid);
    };
    if (!valid()) return source_changed;
    if (cancelled(context)) return S_OK;
    auto handler = Make<Activation>();
    if (!handler.Get()) return E_OUTOFMEMORY;
    if (!handler->done.valid()) return E_FAIL;
    handler->configure(pid, system_audio);
    ComPtr<IActivateAudioInterfaceAsyncOperation> operation;
    HRESULT hr = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
        __uuidof(IAudioClient), &handler->variant, handler.Get(), operation.GetAddressOf());
    if (FAILED(hr)) return hr;
    const auto deadline = GetTickCount64() + 5000;
    for (;;) {
        if (cancelled(context)) return S_OK;
        const auto wait = WaitForSingleObject(handler->done.value, 50);
        if (wait == WAIT_OBJECT_0) break;
        if (wait != WAIT_TIMEOUT) return E_FAIL;
        if (GetTickCount64() >= deadline) return HRESULT_FROM_WIN32(ERROR_TIMEOUT);
    }
    if (FAILED(handler->status)) return handler->status;
    if (!valid()) return source_changed;
    auto client = handler->client;
    if (!client.Get()) return E_POINTER;
    WAVEFORMATEX format{};
    format.wFormatTag = WAVE_FORMAT_PCM;
    format.nChannels = 2;
    format.nSamplesPerSec = 48000;
    format.wBitsPerSample = 16;
    format.nBlockAlign = 4;
    format.nAvgBytesPerSec = 192000;
    hr = client->Initialize(AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
        0, 0, &format, nullptr);
    if (FAILED(hr)) return hr;
    Handle event(CreateEventW(nullptr, FALSE, FALSE, nullptr));
    if (!event.valid()) return E_FAIL;
    if (FAILED(hr = client->SetEventHandle(event.value))) return hr;
    ComPtr<IAudioCaptureClient> reader;
    if (FAILED(hr = client->GetService(IID_PPV_ARGS(reader.GetAddressOf())))) return hr;
    if (cancelled(context)) return S_OK;
    if (!valid()) return source_changed;
    if (FAILED(hr = client->Start())) return hr;
    struct StopClient { IAudioClient* value; ~StopClient() { value->Stop(); } } stop{client.Get()};
    if (!ready(context)) return S_OK;
    auto checked = GetTickCount64();
    while (!cancelled(context)) {
        const auto wait = WaitForSingleObject(event.value, 50);
        if (wait != WAIT_OBJECT_0 && wait != WAIT_TIMEOUT) return E_FAIL;
        if (WaitForSingleObject(process.value, 0) != WAIT_TIMEOUT) return source_changed;
        if (GetTickCount64() - checked >= 1000) {
            if (!valid()) return source_changed;
            checked = GetTickCount64();
        }
        // Poll on timeout too, so no frame depends solely on an event signal.
        UINT32 frames = 0;
        if (FAILED(hr = reader->GetNextPacketSize(&frames))) return hr;
        while (frames && !cancelled(context)) {
            BYTE* bytes = nullptr;
            DWORD flags = 0;
            if (FAILED(hr = reader->GetBuffer(&bytes, &frames, &flags, nullptr, nullptr))) return hr;
            const bool silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT) != 0;
            const bool keep = pcm(context, silent ? nullptr : reinterpret_cast<const int16_t*>(bytes), frames) != 0;
            if (FAILED(hr = reader->ReleaseBuffer(frames))) return hr;
            if (!keep) return S_OK;
            if (FAILED(hr = reader->GetNextPacketSize(&frames))) return hr;
        }
    }
    return S_OK;
}
} // namespace

extern "C" int32_t postline_wasapi_list(void* context, ListCallback callback) noexcept {
    try { return list_sources(context, callback); } catch (...) { return E_FAIL; }
}
extern "C" int32_t postline_wasapi_capture(uint32_t pid, uint64_t created, void* context,
    CancelCallback cancelled, ReadyCallback ready, PcmCallback pcm) noexcept {
    try { return capture(pid, created, context, cancelled, ready, pcm); } catch (...) { return E_FAIL; }
}

// Resolve the normal Windows playback endpoint, which may differ from the
// communications endpoint. This does not open a stream or change OS routing.
extern "C" size_t postline_wasapi_default_output(wchar_t* out, size_t capacity) noexcept {
    ComApartment apartment;
    if (FAILED(apartment.status) && apartment.status != RPC_E_CHANGED_MODE) return 0;
    ComPtr<IMMDeviceEnumerator> enumerator;
    if (FAILED(CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL,
        IID_PPV_ARGS(enumerator.GetAddressOf())))) return 0;
    ComPtr<IMMDevice> endpoint;
    if (FAILED(enumerator->GetDefaultAudioEndpoint(eRender, eMultimedia,
        endpoint.GetAddressOf()))) return 0;
    LPWSTR id = nullptr;
    if (FAILED(endpoint->GetId(&id)) || !id) return 0;
    const size_t length = std::wcslen(id);
    if (length <= capacity) std::wmemcpy(out, id, length);
    CoTaskMemFree(id);
    return length <= capacity ? length : 0;
}

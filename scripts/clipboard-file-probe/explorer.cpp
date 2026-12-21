#define NOMINMAX
#include <windows.h>
#include <ole2.h>
#include <shlobj.h>

#include <algorithm>
#include <array>
#include <atomic>
#include <cstddef>
#include <cstdio>
#include <cstring>
#include <cwchar>
#include <iterator>
#include <memory>
#include <new>

namespace {
constexpr ULONG chunkSize = 256 * 1024;
constexpr ULONGLONG idleTimeout = 30'000;
constexpr ULONGLONG batchTimeout = 30 * 60'000;
std::atomic<bool> interrupted{false};
struct File {
    const wchar_t* name;
    LONGLONG size;
};
constexpr File files[] = {{L"mk-probe.bin", 32 * 1024 * 1024}, {L"mk-probe-empty.bin", 0}};

struct Batch {
    explicit Batch(unsigned number) : id(number) { std::printf("batch-open id=%u\n", id); }
    ~Batch() { std::printf("batch-release id=%u bodyBytes=%llu\n", id, bytes); }

    bool current() const {
        auto now = GetTickCount64();
        return !failed && now - lastProgress < idleTimeout && now - started < batchTimeout;
    }

    unsigned id;
    ULONGLONG started = GetTickCount64();
    ULONGLONG lastProgress = started;
    ULONGLONG bytes = 0;
    bool failed = false;
};

struct Source {
    Source(bool failRead, bool slowRead, bool progressFlag, bool asyncOffer)
        : failRead(failRead), slowRead(slowRead), progressFlag(progressFlag), asyncOffer(asyncOffer) {}
    std::shared_ptr<Batch> openBatch() {
        auto batch = active.lock();
        if (!batch || !batch->current()) {
            batch = std::make_shared<Batch>(++lastBatch);
            active = batch;
        }
        return batch;
    }

    bool revokedOrStopped() const { return revoked || interrupted.load(); }

    const bool failRead;
    const bool slowRead;
    const bool progressFlag;
    const bool asyncOffer;
    bool revoked = false;
    unsigned lastBatch = 0;
    std::weak_ptr<Batch> active;
};

template <class Interface, class Derived>
class ComObject : public Interface {
public:
    ULONG STDMETHODCALLTYPE AddRef() override { return ++refs_; }
    ULONG STDMETHODCALLTYPE Release() override {
        auto remaining = --refs_;
        if (!remaining) delete static_cast<Derived*>(this);
        return remaining;
    }

private:
    ULONG refs_ = 1;
};

class FileStream final : public ComObject<IStream, FileStream> {
public:
    FileStream(std::shared_ptr<Source> source, std::shared_ptr<Batch> batch, LONG index,
               LONGLONG offset = 0)
        : source_(std::move(source)), batch_(std::move(batch)), index_(index), offset_(offset) {
        std::printf("stream-open batch=%u index=%ld\n", batch_->id, index_);
    }
    ~FileStream() { std::printf("stream-release batch=%u index=%ld\n", batch_->id, index_); }

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void** result) override {
        if (!result) return E_POINTER;
        *result = nullptr;
        if (iid != IID_IUnknown && iid != IID_IStream && iid != IID_ISequentialStream)
            return E_NOINTERFACE;
        *result = static_cast<IStream*>(this);
        AddRef();
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE Read(void* output, ULONG requested, ULONG* read) override {
        if (read) *read = 0;
        if (!requested) return S_OK;
        if (!output) return STG_E_INVALIDPOINTER;
        if (source_->revokedOrStopped() || !batch_->current()) return STG_E_REVERTED;
        auto available = files[index_].size - offset_;
        if (available <= 0) return S_FALSE;
        if (source_->failRead && batch_->bytes > 0) {
            batch_->failed = true;
            std::printf("read-failed batch=%u bodyBytes=%llu\n", batch_->id, batch_->bytes);
            return STG_E_READFAULT;
        }

        ULONG actual = static_cast<ULONG>(std::min<LONGLONG>(requested, available));
        if (source_->slowRead) {
            HANDLE delay = CreateEventW(nullptr, FALSE, FALSE, nullptr);
            if (!delay) return HRESULT_FROM_WIN32(GetLastError());
            DWORD signaled = 0;
            const HRESULT waited = CoWaitForMultipleHandles(COWAIT_DISPATCH_CALLS, 150, 1, &delay, &signaled);
            CloseHandle(delay);
            if (waited != RPC_S_CALLPENDING && FAILED(waited)) return waited;
        }
        if (source_->revokedOrStopped()) return STG_E_REVERTED;
        if (batch_->failed) return HRESULT_FROM_WIN32(ERROR_CANCELLED);
        auto* bytes = static_cast<unsigned char*>(output);
        std::printf("read batch=%u index=%ld offset=%lld bytes=%lu\n",
                    batch_->id, index_, offset_, actual);
        for (ULONG start = 0; start < actual;) {
            const ULONG count = std::min(chunkSize, actual - start);
            for (ULONG i = 0; i < count; ++i)
                bytes[start + i] = static_cast<unsigned char>((offset_ + start + i) % 251);
            start += count;
        }
        offset_ += actual;
        batch_->bytes += actual;
        batch_->lastProgress = GetTickCount64();
        if (read) *read = actual;
        return actual == requested ? S_OK : S_FALSE;
    }

    HRESULT STDMETHODCALLTYPE Seek(LARGE_INTEGER move, DWORD origin, ULARGE_INTEGER* position) override {
        const LONGLONG previous = offset_;
        LONGLONG base = 0;
        switch (origin) {
        case STREAM_SEEK_SET: break;
        case STREAM_SEEK_CUR: base = offset_; break;
        case STREAM_SEEK_END: base = files[index_].size; break;
        default: return STG_E_INVALIDFUNCTION;
        }
        if (move.QuadPart < -base || move.QuadPart > MAXLONGLONG - base)
            return STG_E_INVALIDFUNCTION;
        offset_ = base + move.QuadPart;
        if (position) position->QuadPart = static_cast<ULONGLONG>(offset_);
        std::printf("seek batch=%u index=%ld from=%lld to=%lld\n",
                    batch_->id, index_, previous, offset_);
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE Stat(STATSTG* info, DWORD flags) override {
        if (!info) return STG_E_INVALIDPOINTER;
        *info = {};
        if (flags != STATFLAG_NONAME) {
            const auto* name = files[index_].name;
            const auto size = (std::wcslen(name) + 1) * sizeof(wchar_t);
            info->pwcsName = static_cast<wchar_t*>(CoTaskMemAlloc(size));
            if (!info->pwcsName) return E_OUTOFMEMORY;
            std::memcpy(info->pwcsName, name, size);
        }
        info->type = STGTY_STREAM;
        info->cbSize.QuadPart = static_cast<ULONGLONG>(files[index_].size);
        info->grfMode = STGM_READ;
        std::printf("stat batch=%u index=%ld bytes=%llu\n", batch_->id, index_, info->cbSize.QuadPart);
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE CopyTo(IStream* target, ULARGE_INTEGER requested,
                                     ULARGE_INTEGER* totalRead, ULARGE_INTEGER* totalWritten) override {
        if (totalRead) totalRead->QuadPart = 0;
        if (totalWritten) totalWritten->QuadPart = 0;
        if (!target) return STG_E_INVALIDPOINTER;
        std::array<unsigned char, 64 * 1024> buffer;
        while (requested.QuadPart) {
            ULONG count = static_cast<ULONG>(std::min<ULONGLONG>(requested.QuadPart, buffer.size()));
            ULONG read = 0;
            HRESULT result = Read(buffer.data(), count, &read);
            if (FAILED(result)) return result;
            if (totalRead) totalRead->QuadPart += read;
            if (read) {
                ULONG written = 0;
                HRESULT write = target->Write(buffer.data(), read, &written);
                if (totalWritten) totalWritten->QuadPart += written;
                if (FAILED(write)) return write;
                if (written != read) return STG_E_MEDIUMFULL;
                requested.QuadPart -= read;
            }
            if (result == S_FALSE) return S_FALSE;
        }
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE Clone(IStream** result) override {
        if (!result) return E_POINTER;
        *result = new (std::nothrow) FileStream(source_, batch_, index_, offset_);
        return *result ? S_OK : E_OUTOFMEMORY;
    }
    HRESULT STDMETHODCALLTYPE Write(const void*, ULONG, ULONG*) override { return STG_E_ACCESSDENIED; }
    HRESULT STDMETHODCALLTYPE SetSize(ULARGE_INTEGER) override { return STG_E_ACCESSDENIED; }
    HRESULT STDMETHODCALLTYPE Commit(DWORD) override { return STG_E_ACCESSDENIED; }
    HRESULT STDMETHODCALLTYPE Revert() override { return STG_E_ACCESSDENIED; }
    HRESULT STDMETHODCALLTYPE LockRegion(ULARGE_INTEGER, ULARGE_INTEGER, DWORD) override { return STG_E_INVALIDFUNCTION; }
    HRESULT STDMETHODCALLTYPE UnlockRegion(ULARGE_INTEGER, ULARGE_INTEGER, DWORD) override { return STG_E_INVALIDFUNCTION; }

private:
    std::shared_ptr<Source> source_;
    std::shared_ptr<Batch> batch_;
    LONG index_;
    LONGLONG offset_;
};

HRESULT hglobal(const void* data, SIZE_T bytes, STGMEDIUM* output) {
    HGLOBAL memory = GlobalAlloc(GMEM_MOVEABLE, bytes);
    if (!memory) return E_OUTOFMEMORY;
    void* mapped = GlobalLock(memory);
    if (!mapped) {
        GlobalFree(memory);
        return E_OUTOFMEMORY;
    }
    std::memcpy(mapped, data, bytes);
    GlobalUnlock(memory);
    output->tymed = TYMED_HGLOBAL;
    output->hGlobal = memory;
    return S_OK;
}

class FileClipboard final : public ComObject<IDataObject, FileClipboard>,
                            public IDataObjectAsyncCapability {
public:
    explicit FileClipboard(std::shared_ptr<Source> source) : source_(std::move(source)) {}

    bool valid() const { return descriptor_ && contents_ && effect_ && origin_; }
    CLIPFORMAT descriptor() const { return descriptor_; }
    CLIPFORMAT contents() const { return contents_; }

    ULONG STDMETHODCALLTYPE AddRef() override { return ComObject::AddRef(); }
    ULONG STDMETHODCALLTYPE Release() override { return ComObject::Release(); }

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void** result) override {
        if (!result) return E_POINTER;
        *result = nullptr;
        if (iid == IID_IUnknown || iid == IID_IDataObject) {
            *result = static_cast<IDataObject*>(this);
        } else if (iid == __uuidof(IDataObjectAsyncCapability) && source_->asyncOffer) {
            std::puts("query-async");
            *result = static_cast<IDataObjectAsyncCapability*>(this);
        } else {
            return E_NOINTERFACE;
        }
        AddRef();
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE SetAsyncMode(BOOL enabled) override {
        asyncMode_ = enabled;
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE GetAsyncMode(BOOL* enabled) override {
        if (!enabled) return E_POINTER;
        *enabled = asyncMode_;
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE StartOperation(IBindCtx*) override {
        if (operation_) return STG_E_INUSE;
        try {
            operation_ = source_->openBatch();
        } catch (const std::bad_alloc&) {
            return E_OUTOFMEMORY;
        }
        std::printf("operation-start batch=%u\n", operation_->id);
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE InOperation(BOOL* active) override {
        if (!active) return E_POINTER;
        *active = operation_ ? TRUE : FALSE;
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE EndOperation(HRESULT result, IBindCtx*, DWORD effect) override {
        if (operation_) {
            std::printf("operation-end batch=%u result=0x%08lx effect=%lu\n",
                        operation_->id, static_cast<unsigned long>(result), effect);
            if (FAILED(result)) operation_->failed = true;
            operation_.reset();
        }
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE QueryGetData(FORMATETC* format) override {
        if (!format) return E_POINTER;
        if (format->dwAspect != DVASPECT_CONTENT) return DV_E_DVASPECT;
        if (format->cfFormat == contents_) {
            if (format->lindex < 0 || format->lindex >= static_cast<LONG>(std::size(files)))
                return DV_E_LINDEX;
            return format->tymed & TYMED_ISTREAM ? S_OK : DV_E_TYMED;
        }
        if (format->cfFormat != descriptor_ && format->cfFormat != effect_ && format->cfFormat != origin_)
            return DV_E_FORMATETC;
        if (format->lindex != -1) return DV_E_LINDEX;
        return format->tymed & TYMED_HGLOBAL ? S_OK : DV_E_TYMED;
    }

    HRESULT STDMETHODCALLTYPE GetData(FORMATETC* format, STGMEDIUM* output) override {
        if (!output) return E_POINTER;
        *output = {};
        HRESULT result = QueryGetData(format);
        if (FAILED(result)) return result;
        if (source_->revokedOrStopped()) return STG_E_REVERTED;

        if (format->cfFormat == descriptor_) {
            struct {
                UINT count;
                FILEDESCRIPTORW descriptors[std::size(files)];
            } group{};
            static_assert(offsetof(decltype(group), descriptors) == offsetof(FILEGROUPDESCRIPTORW, fgd));
            group.count = static_cast<UINT>(std::size(files));
            for (size_t i = 0; i < std::size(files); ++i) {
                auto& descriptor = group.descriptors[i];
                descriptor.dwFlags = FD_FILESIZE | FD_ATTRIBUTES | FD_UNICODE;
                if (source_->progressFlag) descriptor.dwFlags |= FD_PROGRESSUI;
                descriptor.dwFileAttributes = FILE_ATTRIBUTE_NORMAL;
                descriptor.nFileSizeHigh = static_cast<DWORD>(files[i].size >> 32);
                descriptor.nFileSizeLow = static_cast<DWORD>(files[i].size);
                std::wmemcpy(descriptor.cFileName, files[i].name, std::wcslen(files[i].name) + 1);
            }
            std::puts("describe");
            return hglobal(&group, sizeof(group), output);
        }
        if (format->cfFormat == contents_) {
            try {
                auto batch = operation_ ? operation_ : source_->openBatch();
                auto* stream = new FileStream(source_, std::move(batch), format->lindex);
                output->tymed = TYMED_ISTREAM;
                output->pstm = stream;
                return S_OK;
            } catch (const std::bad_alloc&) {
                return E_OUTOFMEMORY;
            }
        }
        DWORD value = format->cfFormat == effect_ ? DROPEFFECT_COPY : 1;
        return hglobal(&value, sizeof(value), output);
    }

    HRESULT STDMETHODCALLTYPE EnumFormatEtc(DWORD direction, IEnumFORMATETC** result) override {
        if (!result) return E_POINTER;
        *result = nullptr;
        if (direction != DATADIR_GET) return E_NOTIMPL;
        FORMATETC formats[] = {
            {descriptor_, nullptr, DVASPECT_CONTENT, -1, TYMED_HGLOBAL},
            {contents_, nullptr, DVASPECT_CONTENT, 0, TYMED_ISTREAM},
            {effect_, nullptr, DVASPECT_CONTENT, -1, TYMED_HGLOBAL},
            {origin_, nullptr, DVASPECT_CONTENT, -1, TYMED_HGLOBAL},
        };
        return SHCreateStdEnumFmtEtc(static_cast<UINT>(std::size(formats)), formats, result);
    }

    HRESULT STDMETHODCALLTYPE GetDataHere(FORMATETC*, STGMEDIUM*) override { return DATA_E_FORMATETC; }
    HRESULT STDMETHODCALLTYPE GetCanonicalFormatEtc(FORMATETC*, FORMATETC* result) override {
        if (!result) return E_POINTER;
        result->ptd = nullptr;
        return DATA_S_SAMEFORMATETC;
    }
    HRESULT STDMETHODCALLTYPE SetData(FORMATETC*, STGMEDIUM*, BOOL) override { return E_NOTIMPL; }
    HRESULT STDMETHODCALLTYPE DAdvise(FORMATETC*, DWORD, IAdviseSink*, DWORD*) override { return OLE_E_ADVISENOTSUPPORTED; }
    HRESULT STDMETHODCALLTYPE DUnadvise(DWORD) override { return OLE_E_ADVISENOTSUPPORTED; }
    HRESULT STDMETHODCALLTYPE EnumDAdvise(IEnumSTATDATA**) override { return OLE_E_ADVISENOTSUPPORTED; }

private:
    const CLIPFORMAT descriptor_ = static_cast<CLIPFORMAT>(RegisterClipboardFormatW(L"FileGroupDescriptorW"));
    const CLIPFORMAT contents_ = static_cast<CLIPFORMAT>(RegisterClipboardFormatW(L"FileContents"));
    const CLIPFORMAT effect_ = static_cast<CLIPFORMAT>(RegisterClipboardFormatW(L"Preferred DropEffect"));
    const CLIPFORMAT origin_ = static_cast<CLIPFORMAT>(RegisterClipboardFormatW(L"MouseKeyboard.FileProbe"));
    std::shared_ptr<Source> source_;
    std::shared_ptr<Batch> operation_;
    BOOL asyncMode_ = TRUE;
};

bool selfTest(FileClipboard& clipboard, Source& source) {
    FORMATETC descriptor{clipboard.descriptor(), nullptr, DVASPECT_CONTENT, -1, TYMED_HGLOBAL};
    STGMEDIUM info{};
    if (FAILED(clipboard.GetData(&descriptor, &info))) return false;
    ReleaseStgMedium(&info);
    if (source.lastBatch != 0) return false;

    FORMATETC contents{clipboard.contents(), nullptr, DVASPECT_CONTENT, 0, TYMED_ISTREAM};
    STGMEDIUM first{}, empty{};
    if (FAILED(clipboard.GetData(&contents, &first))) return false;
    contents.lindex = 1;
    if (FAILED(clipboard.GetData(&contents, &empty))) {
        ReleaseStgMedium(&first);
        return false;
    }

    auto batch = source.active.lock();
    STATSTG stat{};
    LARGE_INTEGER position{};
    position.QuadPart = 250;
    unsigned char bytes[3]{};
    ULONG count = 0;
    bool ok = batch && source.lastBatch == 1 && batch->bytes == 0 &&
              empty.pstm->Stat(&stat, STATFLAG_NONAME) == S_OK && stat.cbSize.QuadPart == 0 &&
              empty.pstm->Read(bytes, 3, &count) == S_FALSE && count == 0 &&
              first.pstm->Seek(position, STREAM_SEEK_SET, nullptr) == S_OK &&
              first.pstm->Read(bytes, 3, &count) == S_OK && count == 3 &&
              bytes[0] == 250 && bytes[1] == 0 && bytes[2] == 1 && batch->bytes == 3;
    source.revoked = true;
    ok = ok && first.pstm->Read(bytes, 3, &count) == STG_E_REVERTED && count == 0;
    source.revoked = false;
    batch.reset();
    ReleaseStgMedium(&first);
    ReleaseStgMedium(&empty);
    ok = ok && source.active.expired();
    STGMEDIUM repeated{};
    if (FAILED(clipboard.GetData(&contents, &repeated))) return false;
    ReleaseStgMedium(&repeated);
    return ok && source.lastBatch == 2 && source.active.expired();
}

BOOL WINAPI consoleHandler(DWORD event) {
    if (event != CTRL_C_EVENT && event != CTRL_BREAK_EVENT) return FALSE;
    interrupted.store(true);
    return TRUE;
}

bool pumpClipboard(FileClipboard& clipboard, Source& source) {
    if (!SetConsoleCtrlHandler(consoleHandler, TRUE)) return false;
    const HRESULT result = OleSetClipboard(&clipboard);
    if (FAILED(result)) {
        std::fprintf(stderr, "OleSetClipboard failed: 0x%08lx\n", static_cast<unsigned long>(result));
        SetConsoleCtrlHandler(consoleHandler, FALSE);
        return false;
    }
    std::puts("published items=2 bodyBytes=0; paste in Explorer; Ctrl+C revokes");
    while (!interrupted.load() && OleIsCurrentClipboard(&clipboard) == S_OK) {
        if (auto batch = source.active.lock(); batch && !batch->current()) {
            std::printf("batch-inactive id=%u bodyBytes=%llu\n", batch->id, batch->bytes);
            source.active.reset();
        }
        MsgWaitForMultipleObjectsEx(0, nullptr, 100, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        MSG message{};
        while (PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE)) {
            if (message.message == WM_QUIT) interrupted.store(true);
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    source.revoked = true;
    std::puts("revoked");
    if (OleIsCurrentClipboard(&clipboard) == S_OK) OleSetClipboard(nullptr);
    SetConsoleCtrlHandler(consoleHandler, FALSE);
    return true;
}
} // namespace

int main(int argc, char** argv) {
    const bool test = argc == 2 && std::strcmp(argv[1], "--self-test") == 0;
    const bool failRead = argc == 2 && std::strcmp(argv[1], "--fail-read") == 0;
    const bool progress = argc == 2 && std::strcmp(argv[1], "--progress-flag") == 0;
    const bool native = argc == 2 && std::strcmp(argv[1], "--native") == 0;
    const bool slowRead = progress || native || (argc == 2 && std::strcmp(argv[1], "--slow") == 0);
    if (argc != 1 && !test && !failRead && !slowRead) {
        std::fputs("usage: explorer-probe [--self-test|--fail-read|--slow|--progress-flag|--native]\n", stderr);
        return 2;
    }
    std::setvbuf(stdout, nullptr, _IONBF, 0);
    if (FAILED(OleInitialize(nullptr))) return 1;
    auto source = std::make_shared<Source>(failRead, slowRead, progress || native, native);
    auto* clipboard = new FileClipboard(source);
    const bool ok = clipboard->valid() && (test ? selfTest(*clipboard, *source) : pumpClipboard(*clipboard, *source));
    clipboard->Release();
    OleUninitialize();
    return ok ? 0 : 1;
}

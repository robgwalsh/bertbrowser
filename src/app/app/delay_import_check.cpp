// Run on BertBrowser.exe after every link: fails the build when a delay-loaded import has no descriptor of its own.
//
// link.exe gives a delay-loaded DLL one descriptor per name, case-blind, but one group of import slots per spelling.
// Rust's raw-dylib imports spell a DLL in lowercase ("propsys.dll") and the SDK's import libraries in capitals
// ("PROPSYS.dll"), so with both the second group's slots belong to no descriptor and its stubs are wired to the
// first's. __delayLoadHelper2 then indexes the first group's name table by a negative offset and the first call into
// that group dies with an access violation (it was Properties on a file: PSFormatForDisplayAlloc).
//
// The test is that invariant itself: every slot whose stub loads it (`lea rax,[slot]`) is in the table of the
// descriptor that stub hands the helper. Slots are found by scanning the sections that hold the descriptors' tables,
// so a group no descriptor lists is found too.

#include <windows.h>

#include <cstdint>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <iterator>
#include <string>
#include <vector>

namespace {

struct Image {
    std::vector<unsigned char> bytes;
    const IMAGE_NT_HEADERS64* nt = nullptr;
    const IMAGE_SECTION_HEADER* sections = nullptr;
    unsigned section_count = 0;
    uint64_t base = 0;

    const IMAGE_SECTION_HEADER* section_of(uint32_t rva) const {
        for (unsigned i = 0; i < section_count; ++i) {
            const IMAGE_SECTION_HEADER& s = sections[i];
            const uint32_t size = s.Misc.VirtualSize > s.SizeOfRawData ? s.Misc.VirtualSize : s.SizeOfRawData;
            if (rva >= s.VirtualAddress && rva < s.VirtualAddress + size) return &s;
        }
        return nullptr;
    }

    // A pointer to `size` bytes of file at `rva`, or null when the file does not hold them.
    const unsigned char* at(uint32_t rva, size_t size) const {
        const IMAGE_SECTION_HEADER* s = section_of(rva);
        if (!s || rva - s->VirtualAddress + size > s->SizeOfRawData) return nullptr;
        const size_t off = s->PointerToRawData + (rva - s->VirtualAddress);
        return off + size <= bytes.size() ? bytes.data() + off : nullptr;
    }

    template <typename T>
    bool read(uint32_t rva, T& out) const {
        const unsigned char* p = at(rva, sizeof(T));
        if (!p) return false;
        std::memcpy(&out, p, sizeof(T));
        return true;
    }

    std::string text(uint32_t rva) const {
        std::string s;
        for (char c; s.size() < 260 && read(rva + static_cast<uint32_t>(s.size()), c) && c;) s.push_back(c);
        return s;
    }
};

struct Table {
    std::string dll;
    uint32_t descriptor = 0;
    uint32_t first = 0, end = 0;  // slot RVAs, end past the terminating null
};

bool is_code(const Image& img, uint32_t rva) {
    const IMAGE_SECTION_HEADER* s = img.section_of(rva);
    return s && (s->Characteristics & IMAGE_SCN_MEM_EXECUTE);
}

// Whether `value`, read from the slot at `slot`, is a delay-load stub for that slot: code starting `lea rax,[slot]`.
bool is_stub_for(const Image& img, uint64_t value, uint32_t slot) {
    if (value < img.base || value - img.base > 0xFFFFFFFFu) return false;
    const uint32_t rva = static_cast<uint32_t>(value - img.base);
    unsigned char lea[7];
    if (!is_code(img, rva) || !img.read(rva, lea) || lea[0] != 0x48 || lea[1] != 0x8D || lea[2] != 0x05) return false;
    int32_t disp;
    std::memcpy(&disp, lea + 3, 4);
    return static_cast<int64_t>(rva) + 7 + disp == slot;
}

// The descriptor a stub hands the helper: after its `lea rax` the stub jumps to a tail-merge, perhaps through
// another jump, which loads the descriptor with `lea rcx,[descriptor]`. 0 when the code is not that shape.
uint32_t descriptor_of_stub(const Image& img, uint64_t stub_va) {
    uint32_t rva = static_cast<uint32_t>(stub_va - img.base) + 7;
    for (int hops = 0; hops < 3; ++hops) {
        unsigned char op;
        int32_t rel;
        if (!img.read(rva, op) || op != 0xE9 || !img.read(rva + 1, rel)) break;
        rva = static_cast<uint32_t>(static_cast<int64_t>(rva) + 5 + rel);
    }
    for (uint32_t i = 0; i < 96; ++i) {
        unsigned char code[7];
        if (!img.read(rva + i, code)) return 0;
        if (code[0] == 0x48 && code[1] == 0x8D && code[2] == 0x0D) {
            int32_t disp;
            std::memcpy(&disp, code + 3, 4);
            return static_cast<uint32_t>(static_cast<int64_t>(rva + i) + 7 + disp);
        }
    }
    return 0;
}

}  // namespace

int wmain(int argc, wchar_t** argv) {
    if (argc != 2) {
        std::fprintf(stderr, "usage: delay_import_check <exe>\n");
        return 2;
    }
    Image img;
    {
        std::ifstream f(argv[1], std::ios::binary);
        img.bytes.assign(std::istreambuf_iterator<char>(f), std::istreambuf_iterator<char>());
    }
    const auto* dos = reinterpret_cast<const IMAGE_DOS_HEADER*>(img.bytes.data());
    if (img.bytes.size() < sizeof(IMAGE_DOS_HEADER) || dos->e_magic != IMAGE_DOS_SIGNATURE ||
        static_cast<size_t>(dos->e_lfanew) + sizeof(IMAGE_NT_HEADERS64) > img.bytes.size()) {
        std::fprintf(stderr, "delay_import_check: %ls is not a PE file\n", argv[1]);
        return 2;
    }
    img.nt = reinterpret_cast<const IMAGE_NT_HEADERS64*>(img.bytes.data() + dos->e_lfanew);
    if (img.nt->Signature != IMAGE_NT_SIGNATURE || img.nt->OptionalHeader.Magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC) {
        std::fprintf(stderr, "delay_import_check: %ls is not a 64-bit image\n", argv[1]);
        return 2;
    }
    img.base = img.nt->OptionalHeader.ImageBase;
    img.sections = IMAGE_FIRST_SECTION(img.nt);
    img.section_count = img.nt->FileHeader.NumberOfSections;

    const IMAGE_DATA_DIRECTORY& dir = img.nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT];
    if (dir.Size == 0) return 0;

    std::vector<Table> tables;
    for (uint32_t rva = dir.VirtualAddress;; rva += sizeof(IMAGE_DELAYLOAD_DESCRIPTOR)) {
        IMAGE_DELAYLOAD_DESCRIPTOR d;
        if (!img.read(rva, d)) {
            std::fprintf(stderr, "delay_import_check: the delay import directory runs off the file\n");
            return 2;
        }
        if (d.DllNameRVA == 0) break;
        Table t{img.text(d.DllNameRVA), rva, d.ImportAddressTableRVA, d.ImportAddressTableRVA};
        for (uint64_t slot; img.read(t.end, slot);) {
            t.end += 8;
            if (slot == 0) break;
        }
        tables.push_back(t);
    }
    if (tables.empty()) return 0;

    std::vector<const IMAGE_SECTION_HEADER*> holding;
    for (const Table& t : tables) {
        const IMAGE_SECTION_HEADER* s = img.section_of(t.first);
        bool seen = !s;
        for (const IMAGE_SECTION_HEADER* h : holding) seen = seen || h == s;
        if (!seen) holding.push_back(s);
    }
    auto dll_of = [&](uint32_t descriptor) -> const char* {
        for (const Table& t : tables) {
            if (t.descriptor == descriptor) return t.dll.c_str();
        }
        return "no descriptor";
    };

    int stubs = 0, miswired = 0;
    for (const IMAGE_SECTION_HEADER* s : holding) {
        const uint32_t size = s->Misc.VirtualSize < s->SizeOfRawData ? s->Misc.VirtualSize : s->SizeOfRawData;
        for (uint32_t rva = s->VirtualAddress; rva + 8 <= s->VirtualAddress + size; rva += 8) {
            uint64_t value = 0;
            if (!img.read(rva, value) || !is_stub_for(img, value, rva)) continue;
            ++stubs;
            const Table* owner = nullptr;
            for (const Table& t : tables) {
                if (rva >= t.first && rva < t.end) owner = &t;
            }
            const uint32_t wired = descriptor_of_stub(img, value);
            if (owner && wired == owner->descriptor) continue;
            if (miswired++ == 0) {
                std::fprintf(stderr,
                             "delay_import_check: %ls has delay-load imports wired to a descriptor that does not own "
                             "them, and the first call to one crashes in __delayLoadHelper2. A DLL in /DELAYLOAD is "
                             "imported under two spellings (Rust's raw-dylib in lowercase, an SDK import library in "
                             "capitals): take it out of /DELAYLOAD (src/app/CMakeLists.txt).\n",
                             argv[1]);
            }
            std::fprintf(stderr, "  slot at RVA 0x%X: in the table of %s, its stub passes %s\n", rva,
                         owner ? owner->dll.c_str() : "no descriptor", dll_of(wired));
        }
    }
    if (stubs == 0) {
        // Not stubs of the shape link.exe and lld-link write: nothing could be checked, which is not a pass.
        std::fprintf(stderr, "delay_import_check: found none of %ls's delay-load stubs; update the check\n", argv[1]);
        return 1;
    }
    return miswired ? 1 : 0;
}

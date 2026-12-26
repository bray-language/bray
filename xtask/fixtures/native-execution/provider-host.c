#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "provider-host.h"

#if defined(_WIN32)
#include <windows.h>
#else
#include <dlfcn.h>
#endif

#if defined(__APPLE__)
#include <mach-o/loader.h>
#include <mach-o/nlist.h>
#include <mach/mach.h>
#endif

extern uint32_t bray_runtime_provider_domain_access(provider_domain*);

provider_domain provider_host_domain;

const provider_callbacks provider_host_callbacks =
    {provider_host_retain, provider_host_release, provider_host_references};

#if defined(_WIN32)
// Windows binds each image's CRT imports directly instead of interposing the
// host's definitions. Bind the provider's aligned allocator imports to the
// host's allocation probe so it observes and denies provider allocations as
// it does on other targets.
static void bind_allocation_probe(HMODULE library)
{
    uint8_t* base = (uint8_t*)library;
    const IMAGE_NT_HEADERS* headers = (const IMAGE_NT_HEADERS*)(base + ((const IMAGE_DOS_HEADER*)base)->e_lfanew);
    IMAGE_DATA_DIRECTORY imports = headers->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_IMPORT];

    if (imports.Size == 0)
        return;

    for (const IMAGE_IMPORT_DESCRIPTOR* module = (const IMAGE_IMPORT_DESCRIPTOR*)(base + imports.VirtualAddress);
         module->Name != 0;
         module += 1)
    {
        const IMAGE_THUNK_DATA* names = (const IMAGE_THUNK_DATA*)(base + module->OriginalFirstThunk);
        IMAGE_THUNK_DATA* addresses = (IMAGE_THUNK_DATA*)(base + module->FirstThunk);

        for (; names->u1.AddressOfData != 0; names += 1, addresses += 1)
        {
            if (IMAGE_SNAP_BY_ORDINAL(names->u1.Ordinal))
                continue;

            const char* name = ((const IMAGE_IMPORT_BY_NAME*)(base + names->u1.AddressOfData))->Name;
            ULONGLONG probe = 0;

            if (strcmp(name, "_aligned_malloc") == 0)
                probe = (ULONGLONG)(uintptr_t)_aligned_malloc;
            else if (strcmp(name, "_aligned_realloc") == 0)
                probe = (ULONGLONG)(uintptr_t)_aligned_realloc;
            else if (strcmp(name, "_aligned_free") == 0)
                probe = (ULONGLONG)(uintptr_t)_aligned_free;
            else
                continue;

            ULONGLONG* slot = &addresses->u1.Function;
            DWORD protection;

            if (!VirtualProtect(slot, sizeof(*slot), PAGE_READWRITE, &protection))
                abort();

            *slot = probe;

            if (!VirtualProtect(slot, sizeof(*slot), protection, &protection))
                abort();
        }
    }
}
#elif defined(__APPLE__)
// Darwin records which library provides each import, so an image also binds the
// C library's allocator directly. Point its allocator imports to the host's
// allocation probe, as on Windows.
static uintptr_t allocation_probe(const char* name)
{
    if (strcmp(name, "_malloc") == 0)
        return (uintptr_t)malloc;

    if (strcmp(name, "_aligned_alloc") == 0)
        return (uintptr_t)aligned_alloc;

    if (strcmp(name, "_realloc") == 0)
        return (uintptr_t)realloc;

    if (strcmp(name, "_free") == 0)
        return (uintptr_t)free;

    return 0;
}

static void protect_segment(const struct segment_command_64* segment, uintptr_t slide, vm_prot_t protection)
{
    // The loader leaves only the segments with this flag unwritable.
    if ((segment->flags & SG_READ_ONLY) == 0)
        return;

    if (vm_protect(mach_task_self(), segment->vmaddr + slide, segment->vmsize, 0, protection) != KERN_SUCCESS)
        abort();
}

static void bind_allocation_probe(const struct mach_header_64* header)
{
    const struct load_command* commands = (const struct load_command*)(header + 1);
    const struct load_command* command = commands;
    const struct symtab_command* symbol_table = NULL;
    const struct dysymtab_command* dynamic_table = NULL;
    uintptr_t slide = 0;
    uintptr_t link_data = 0;

    for (uint32_t index = 0; index < header->ncmds; index += 1)
    {
        const struct segment_command_64* segment = (const struct segment_command_64*)command;

        if (command->cmd == LC_SYMTAB)
            symbol_table = (const struct symtab_command*)command;
        else if (command->cmd == LC_DYSYMTAB)
            dynamic_table = (const struct dysymtab_command*)command;
        else if (command->cmd == LC_SEGMENT_64 && strcmp(segment->segname, SEG_TEXT) == 0)
            slide = (uintptr_t)header - segment->vmaddr;
        else if (command->cmd == LC_SEGMENT_64 && strcmp(segment->segname, SEG_LINKEDIT) == 0)
            link_data = segment->vmaddr - segment->fileoff;

        command = (const struct load_command*)((const uint8_t*)command + command->cmdsize);
    }

    if (symbol_table == NULL || dynamic_table == NULL)
        abort();

    link_data += slide;

    const struct nlist_64* symbols = (const struct nlist_64*)(link_data + symbol_table->symoff);
    const char* names = (const char*)(link_data + symbol_table->stroff);
    const uint32_t* indirect = (const uint32_t*)(link_data + dynamic_table->indirectsymoff);

    command = commands;

    for (uint32_t index = 0; index < header->ncmds; index += 1)
    {
        const struct segment_command_64* segment = (const struct segment_command_64*)command;

        command = (const struct load_command*)((const uint8_t*)command + command->cmdsize);

        if (segment->cmd != LC_SEGMENT_64)
            continue;

        const struct section_64* sections = (const struct section_64*)(segment + 1);

        for (uint32_t position = 0; position < segment->nsects; position += 1)
        {
            const struct section_64* section = &sections[position];
            uint32_t type = section->flags & SECTION_TYPE;

            if (type != S_NON_LAZY_SYMBOL_POINTERS && type != S_LAZY_SYMBOL_POINTERS)
                continue;

            uintptr_t* slots = (uintptr_t*)(section->addr + slide);

            protect_segment(segment, slide, VM_PROT_READ | VM_PROT_WRITE | VM_PROT_COPY);

            for (uint64_t slot = 0; slot < section->size / sizeof(*slots); slot += 1)
            {
                uint32_t symbol = indirect[section->reserved1 + slot];

                if ((symbol & (INDIRECT_SYMBOL_ABS | INDIRECT_SYMBOL_LOCAL)) != 0)
                    continue;

                uintptr_t probe = allocation_probe(names + symbols[symbol].n_un.n_strx);

                if (probe != 0)
                    slots[slot] = probe;
            }

            protect_segment(segment, slide, VM_PROT_READ);
        }
    }
}
#endif

void* provider_host_open(const char* path)
{
#if defined(_WIN32)
    HMODULE library = LoadLibraryA(path);

    if (library != NULL)
        bind_allocation_probe(library);

    return library;
#else
    void* library = dlopen(path, RTLD_NOW | RTLD_LOCAL);

    if (library == NULL)
        fprintf(stderr, "%s\n", dlerror());

#if defined(__APPLE__)
    Dl_info image;

    if (library != NULL)
    {
        if (dladdr(dlsym(library, "bray_linked_product_host"), &image) == 0)
            abort();

        bind_allocation_probe((const struct mach_header_64*)image.dli_fbase);
    }
#endif

    return library;
#endif
}

void* provider_host_symbol(void* library, const char* name)
{
#if defined(_WIN32)
    return (void*)GetProcAddress((HMODULE)library, name);
#else
    return dlsym(library, name);
#endif
}

void provider_host_initialize(void)
{
    if (bray_runtime_provider_domain_access(&provider_host_domain) != 0)
    {
        abort();
    }
}

void provider_host_retain(uintptr_t context)
{
    provider_host_owner* owner = (provider_host_owner*)context;
    size_t previous = atomic_fetch_add_explicit(&owner->references, 1, memory_order_acq_rel);

    if (previous == 0 || previous == SIZE_MAX)
    {
        abort();
    }
}

size_t provider_host_references(uintptr_t context)
{
    provider_host_owner* owner = (provider_host_owner*)context;

    if (owner->observe != NULL)
    {
        owner->observe(owner);
    }

    return atomic_load_explicit(&owner->references, memory_order_acquire);
}

void provider_host_release(uintptr_t context)
{
    provider_host_owner* owner = (provider_host_owner*)context;
    size_t previous = atomic_fetch_sub_explicit(&owner->references, 1, memory_order_acq_rel);

    if (previous == 0)
    {
        abort();
    }

    if (previous == 1)
    {
#if defined(_WIN32)
        if (!FreeLibrary((HMODULE)owner->library))
#else
        if (dlclose(owner->library) != 0)
#endif
        {
            abort();
        }

        owner->closes += 1;
    }
    else if (owner->descriptor != 0)
    {
        (void)provider_host_domain.notify(owner->descriptor, context, &provider_host_callbacks);
    }
}

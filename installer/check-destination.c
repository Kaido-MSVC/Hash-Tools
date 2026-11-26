// Copyright (c) 2026 Kaido-MSVC
// SPDX-License-Identifier: MIT

#define UNICODE
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <msiquery.h>
#include <strsafe.h>

// Windows paths are limited to 32,767 UTF-16 code units, including the terminator.
#define PATH_CAPACITY 32768

static const WCHAR *const app_files[] = {
    L"HashTools.exe", L"README.md", L"LICENSE", L"CHANGELOG.md", L"THIRD-PARTY-NOTICES.md"
};

static BOOL strip_trailing_slash(WCHAR *path)
{
    size_t end = 0;
    if (FAILED(StringCchLengthW(path, PATH_CAPACITY, &end)) || end <= 3) {
        return FALSE;
    }
    if (path[end - 1] == L'\\') {
        path[end - 1] = L'\0';
    }
    return TRUE;
}

static BOOL safe_path(const WCHAR *path, BOOL directory)
{
    DWORD attributes = GetFileAttributesW(path);
    if (attributes == INVALID_FILE_ATTRIBUTES) {
        DWORD error = GetLastError();
        return error == ERROR_FILE_NOT_FOUND || error == ERROR_PATH_NOT_FOUND;
    }
    return directory && (attributes & FILE_ATTRIBUTE_DIRECTORY) != 0 &&
           (attributes & FILE_ATTRIBUTE_REPARSE_POINT) == 0;
}

static UINT destination_error(MSIHANDLE install)
{
    MSIHANDLE record = MsiCreateRecord(0);
    if (record != 0) {
        MsiRecordSetStringW(record, 0,
            L"安裝位置或捷徑已包含同名項目，或無法安全檢查。請選擇其他資料夾，並確認未使用同名捷徑。");
        MsiProcessMessage(install, INSTALLMESSAGE_ERROR, record);
        MsiCloseHandle(record);
    }
    return ERROR_INSTALL_FAILURE;
}

static BOOL safe_target(MSIHANDLE install, const WCHAR *directory, const WCHAR *name,
                        BOOL is_directory, WCHAR *path)
{
    DWORD length = PATH_CAPACITY;
    return MsiGetTargetPathW(install, directory, path, &length) == ERROR_SUCCESS &&
           SUCCEEDED(StringCchCatW(path, PATH_CAPACITY, name)) && safe_path(path, is_directory);
}

static BOOL old_install_directory(MSIHANDLE install, const WCHAR *product, WCHAR *path)
{
    WCHAR upgrade_code[39];
    DWORD length = ARRAYSIZE(upgrade_code);
    if (MsiGetPropertyW(install, L"HashToolsUpgradeCode", upgrade_code, &length) != ERROR_SUCCESS ||
        length != 38 || MsiQueryProductStateW(product) != INSTALLSTATE_DEFAULT) {
        return FALSE;
    }
    WCHAR candidate[39];
    DWORD index = 0;
    do {
        if (MsiEnumRelatedProductsW(upgrade_code, 0, index++, candidate) != ERROR_SUCCESS) {
            return FALSE;
        }
    } while (CompareStringOrdinal(product, -1, candidate, -1, TRUE) != CSTR_EQUAL);

    length = PATH_CAPACITY;
    if (MsiGetProductInfoW(product, INSTALLPROPERTY_INSTALLLOCATION, path, &length) == ERROR_SUCCESS && length != 0) {
        return strip_trailing_slash(path);
    }
    // 舊候選版只將路徑寫入專案的 HKCU 安裝登錄。
    WCHAR key[256];
    length = ARRAYSIZE(key);
    if (MsiGetPropertyW(install, L"HashToolsInstallKey", key, &length) != ERROR_SUCCESS || length == 0) {
        return FALSE;
    }
    DWORD bytes = PATH_CAPACITY * sizeof(WCHAR);
    return RegGetValueW(HKEY_CURRENT_USER, key, L"InstallLocation", RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
                        NULL, path, &bytes) == ERROR_SUCCESS && strip_trailing_slash(path);
}

static BOOL plain_old_directory(WCHAR *path, WCHAR *normalized)
{
    DWORD length = GetFullPathNameW(path, PATH_CAPACITY, normalized, NULL);
    if (length < 4 || length >= PATH_CAPACITY || wcscmp(path, normalized) != 0 ||
        path[1] != L':' || path[2] != L'\\') {
        return FALSE;
    }
    WCHAR drive[] = { path[0], L':', L'\\', L'\0' };
    UINT drive_kind = GetDriveTypeW(drive);
    if (drive_kind != DRIVE_FIXED && drive_kind != DRIVE_REMOVABLE) {
        return FALSE;
    }
    // 舊位置的每一層都必須是一般資料夾或已不存在。
    for (WCHAR *part = path + 3; *part != L'\0'; ++part) {
        if (*part == L'\\') {
            *part = L'\0';
            BOOL safe = safe_path(path, TRUE);
            *part = L'\\';
            if (!safe) {
                return FALSE;
            }
        }
    }
    return safe_path(path, TRUE);
}

static BOOL plan_relocation(MSIHANDLE install, WCHAR *old_directory, WCHAR *scratch)
{
    if (!plain_old_directory(old_directory, scratch) ||
        FAILED(StringCchPrintfW(scratch, PATH_CAPACITY, L"%ls\\licenses", old_directory)) ||
        !safe_path(scratch, TRUE)) {
        return FALSE;
    }
    return MsiSetPropertyW(install, L"OldHashToolsDir", old_directory) == ERROR_SUCCESS &&
           MsiSetPropertyW(install, L"OldHashToolsLicenseDir", scratch) == ERROR_SUCCESS;
}

__declspec(dllexport) UINT __stdcall CheckDestination(MSIHANDLE install)
{
    WCHAR related[39];
    DWORD length = ARRAYSIZE(related);
    if (MsiGetPropertyW(install, L"WIX_UPGRADE_DETECTED", related, &length) != ERROR_SUCCESS) {
        return destination_error(install);
    }
    // 一次只接受一筆已安裝的舊產品。多筆或未完整登錄需要先處理。
    BOOL upgrade = length != 0;
    WCHAR *paths = HeapAlloc(GetProcessHeap(), 0, 2 * PATH_CAPACITY * sizeof(WCHAR));
    if (paths == NULL) {
        return ERROR_OUTOFMEMORY;
    }
    WCHAR *saved = paths + PATH_CAPACITY;
    length = PATH_CAPACITY;
    BOOL safe = MsiGetTargetPathW(install, L"INSTALLFOLDER", paths, &length) == ERROR_SUCCESS &&
                strip_trailing_slash(paths);
    BOOL same_path = FALSE;
    if (safe && upgrade) {
        safe = old_install_directory(install, related, saved);
        same_path = safe && CompareStringOrdinal(paths, -1, saved, -1, TRUE) == CSTR_EQUAL;
    }
    if (safe && !same_path) {
        safe = safe_path(paths, TRUE);
        for (size_t index = 0; safe && index < ARRAYSIZE(app_files); ++index) {
            safe = safe_target(install, L"INSTALLFOLDER", app_files[index], FALSE, paths);
        }
        safe = safe && safe_target(install, L"INSTALLFOLDER", L"licenses", TRUE, paths) &&
               safe_target(install, L"LicenseDir", L"THIRD-PARTY-LICENSES.txt", FALSE, paths) &&
               safe_target(install, L"LicenseDir", L"components.tsv", FALSE, paths);
        if (safe && upgrade) {
            safe = plan_relocation(install, saved, paths);
        }
    }
    if (safe && !upgrade) {
        INSTALLSTATE installed;
        INSTALLSTATE action;
        safe = safe_target(install, L"ProgramMenuFolder", L"Hash Tools.lnk", FALSE, paths) &&
               MsiGetFeatureStateW(install, L"DesktopLinkFeature", &installed, &action) == ERROR_SUCCESS &&
               (action != INSTALLSTATE_LOCAL ||
                safe_target(install, L"DesktopFolder", L"Hash Tools.lnk", FALSE, paths));
    }
    HeapFree(GetProcessHeap(), 0, paths);
    return safe ? ERROR_SUCCESS : destination_error(install);
}

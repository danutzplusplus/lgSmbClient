//! NTSTATUS codes the client reacts to (MS-ERREF 2.3).

pub const SUCCESS: u32 = 0x0000_0000;
pub const PENDING: u32 = 0x0000_0103;
pub const BUFFER_OVERFLOW: u32 = 0x8000_0005;
pub const NO_MORE_FILES: u32 = 0x8000_0006;
pub const MORE_PROCESSING_REQUIRED: u32 = 0xC000_0016;
pub const END_OF_FILE: u32 = 0xC000_0011;
pub const ACCESS_DENIED: u32 = 0xC000_0022;
pub const OBJECT_NAME_NOT_FOUND: u32 = 0xC000_0034;
pub const OBJECT_PATH_NOT_FOUND: u32 = 0xC000_003A;
pub const LOGON_FAILURE: u32 = 0xC000_006D;
pub const ACCOUNT_RESTRICTION: u32 = 0xC000_006E;
pub const PASSWORD_EXPIRED: u32 = 0xC000_0071;
pub const ACCOUNT_DISABLED: u32 = 0xC000_0072;
pub const NOT_SUPPORTED: u32 = 0xC000_00BB;
pub const BAD_NETWORK_NAME: u32 = 0xC000_00CC;
pub const USER_SESSION_DELETED: u32 = 0xC000_0203;
pub const NETWORK_SESSION_EXPIRED: u32 = 0xC000_035C;
pub const FILE_IS_A_DIRECTORY: u32 = 0xC000_00BA;
pub const NOT_A_DIRECTORY: u32 = 0xC000_0103;
pub const SHARING_VIOLATION: u32 = 0xC000_0043;
pub const INVALID_PARAMETER: u32 = 0xC000_000D;

pub fn describe(code: u32) -> &'static str {
    match code {
        SUCCESS => "success",
        ACCESS_DENIED => "access denied",
        OBJECT_NAME_NOT_FOUND => "file or folder not found",
        OBJECT_PATH_NOT_FOUND => "path not found",
        LOGON_FAILURE => "logon failure: wrong user name or password",
        ACCOUNT_RESTRICTION => "account restriction (e.g. empty password not allowed)",
        PASSWORD_EXPIRED => "password expired",
        ACCOUNT_DISABLED => "account disabled",
        NOT_SUPPORTED => "not supported by server",
        BAD_NETWORK_NAME => "share not found",
        USER_SESSION_DELETED | NETWORK_SESSION_EXPIRED => "session expired",
        FILE_IS_A_DIRECTORY => "is a directory",
        NOT_A_DIRECTORY => "not a directory",
        SHARING_VIOLATION => "file is locked by another client",
        INVALID_PARAMETER => "invalid parameter",
        END_OF_FILE => "end of file",
        _ => "server error",
    }
}

/// True for errors after which the session must be re-established.
pub fn is_session_lost(code: u32) -> bool {
    matches!(code, USER_SESSION_DELETED | NETWORK_SESSION_EXPIRED)
}

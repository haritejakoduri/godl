package org.rustls.platformverifier;

/** Read by the Rust side, field by field. The numbers are its own. */
final class VerificationResult {
    static final int OK = 0;
    static final int UNAVAILABLE = 1;
    static final int EXPIRED = 2;
    static final int UNKNOWN_CERTIFICATE = 3;
    static final int INVALID_ENCODING = 5;

    private final int code;
    private final String message;

    VerificationResult(int code, String message) {
        this.code = code;
        this.message = message;
    }
}

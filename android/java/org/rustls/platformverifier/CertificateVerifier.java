package org.rustls.platformverifier;

import android.content.Context;
import android.net.http.X509TrustManagerExtensions;
import java.io.ByteArrayInputStream;
import java.security.KeyStore;
import java.security.cert.CertificateException;
import java.security.cert.CertificateExpiredException;
import java.security.cert.CertificateFactory;
import java.security.cert.CertificateNotYetValidException;
import java.security.cert.X509Certificate;
import javax.net.ssl.TrustManager;
import javax.net.ssl.TrustManagerFactory;
import javax.net.ssl.X509TrustManager;

/**
 * The Java half of the Rust crate rustls-platform-verifier, which finds it by its name: asks Android whether to trust a server.
 *
 * <p>Written for godl, to do what Android's own HTTPS client does. The crate's version of it (up to 0.1.1) also looks for
 * revocations, and takes certificates it can find nothing out about, of which there are many now, for revoked ones.
 */
final class CertificateVerifier {
    private static X509TrustManagerExtensions trust;

    private CertificateVerifier() {}

    /** The certificates are in DER, the server's own first. The Rust side checks the server's name once more. */
    private static VerificationResult verifyCertificateChain(
            Context context, String server, String authType, String[] usages, byte[] ocsp, long time, byte[][] certificates) {
        X509Certificate[] chain = new X509Certificate[certificates.length];
        try {
            CertificateFactory f = CertificateFactory.getInstance("X.509");
            for (int i = 0; i < chain.length; i++) {
                chain[i] = (X509Certificate) f.generateCertificate(new ByteArrayInputStream(certificates[i]));
            }
        } catch (CertificateException e) {
            return new VerificationResult(VerificationResult.INVALID_ENCODING, e.toString());
        }
        X509TrustManagerExtensions trust;
        try {
            trust = trust();
        } catch (Exception e) {
            return new VerificationResult(VerificationResult.UNAVAILABLE, e.toString());
        }
        try {
            trust.checkServerTrusted(chain, authType, server);
            return new VerificationResult(VerificationResult.OK, null);
        } catch (CertificateException | RuntimeException e) {
            for (Throwable t = e; t != null; t = t.getCause()) {
                if (t instanceof CertificateExpiredException || t instanceof CertificateNotYetValidException) {
                    return new VerificationResult(VerificationResult.EXPIRED, e.toString());
                }
            }
            return new VerificationResult(VerificationResult.UNKNOWN_CERTIFICATE, e.toString());
        }
    }

    private static synchronized X509TrustManagerExtensions trust() throws Exception {
        if (trust == null) {
            TrustManagerFactory f = TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm());
            // The system's.
            f.init((KeyStore) null);
            for (TrustManager m : f.getTrustManagers()) {
                if (m instanceof X509TrustManager) {
                    trust = new X509TrustManagerExtensions((X509TrustManager) m);
                    return trust;
                }
            }
            throw new IllegalStateException("no X509TrustManager");
        }
        return trust;
    }
}

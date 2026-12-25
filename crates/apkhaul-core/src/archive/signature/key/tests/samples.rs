//! Signatures of `message` that aws-lc-rs verifies but can't make, from OpenSSL.

use super::super::Hash;

pub(super) const RSA_1024: &str = "MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQCsjiNyX6VA1t3TLPn3EKUWcjbQ2Sv5BXBSRZR++EGtw2VdIxfZwJliZBg4v6FbbPQMi/s7nHkU9z49UJpdFUzFI0aXBF+BPKnEEOMjIQlaP11Jsph9SRc4OPYnw4EeU9IOUUHSVUbZDd13vhKOPSp/bDd8xVByywG9GQpLqX9XHwIDAQAB";
pub(super) const P256: &str = "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE3BCurhfWWELm/R46MlFZ2CA4SAF1b3aui0aQ3cB6m26u+gUH8UH/ep9/7RYmu7ljWRah8XrLMUuTdeOKG+PlAw==";
pub(super) const P384: &str = "MHYwEAYHKoZIzj0CAQYFK4EEACIDYgAECnxFQxZGfcoNiI7IVdpZ8yBtGU2sYa5qpvp9l0jlNC7Ex8c1cteqoCw/yBLd4Zz9kzBctrugGQzBG3ooXhtXtKAt+nSFU+vOsRykvIbSTWg44akKf+3kQ7sEJbQjSAzE";
pub(super) const P521: &str = "MIGbMBAGByqGSM49AgEGBSuBBAAjA4GGAAQBVo0ruxtPSAAuqF0yIcMDPfT3bry424SylzVMbv9wGw8RueI+LWNpqCqhGgT+ZE4t+53FwMIRmlPVTz3D/8Q0iY0ArcWPgpLr4SI95lB7uUxcSiFFf2V+jQeJiJXqXIA/o0Sw2NCWkbrN3fLgx/VK3rhWU8QLsBq8nh5m8HSipKAvihg=";
pub(super) const RSA_512: &str = "MFwwDQYJKoZIhvcNAQEBBQADSwAwSAJBAMImj8q8e0Yx8eCP7Z+p/37hRBNPHKf16B5vlPRSBJBzg5IDZPgS1rXSo3bW8YlL3BmuY8Ea+doccZDjBGXWsOMCAwEAAQ==";
pub(super) const SECP256K1: &str = "MFYwEAYHKoZIzj0CAQYFK4EEAAoDQgAEgemlmbxJlOciifHBdooj/98A7P3zpu3/virSnYaz/FSmksJvUKcW6LnihEQadqEBHgHu1snIC7p55U09lHA62w==";

/// Key, hash function, and signature.
pub(super) const SIGNATURES: &[(&str, Hash, &str)] = &[
    (
        RSA_1024,
        Hash::Sha1,
        "eOQXKG3OFtd2x3OBdlc57p647DqV/uHBc6MOo2USY67Teb0SMus/OPN8xMm6xSeNBh1AOzJDyaEM7tCj74/aiDNseamqx3sXcp6eCi/Eh8AzfrT7CM5pHOOFlpZr7lc20n5SLy9FI+hoNmU4UmYbIGkOdCpTkOqzr65yMhzAuxw=",
    ),
    (
        RSA_1024,
        Hash::Sha256,
        "XzTC2B2EzfGI9GSUu8P4k2a2Wdz1M8C74eVVyDLgMhPnW/r0Gxy32NBZxs9VshJmXot1NWkMbENlQNO8cWdUb5cq2Jteoayn0eHlEMnn2sRkiB8h50I3ynxaQnRWQOf3tJQLROaIr7gSg3XzBHyw8MWZR1xVJb7ZOggOgHx9JTs=",
    ),
    (
        RSA_1024,
        Hash::Sha512,
        "nhWk42rRZPa2OhfmtIHYUwJ5Ww+4J/LElGMNLitAU1YVQea+hy6xm/VLi8Pwsp2Yy6ExJLaf6iyiTy79PZTV/M3VB5DrZ+BSFxINumHE2MQ5JhWjq0T8l9njqX5SrFdsp1NgvUAoxz6lIO7ZHkBl79fz6pP3N3wRFB+W6lGj8Qc=",
    ),
    (
        P256,
        Hash::Sha1,
        "MEUCIQCelnPzz+Gj/Bo2gPKfh9BsaAvwBEPeHeK4dyCnsZjgGgIgGGs8rcGnyEVD/9657XHOS9AnAD6j/xBXWp2yxA/PDwg=",
    ),
    (
        P256,
        Hash::Sha384,
        "MEUCIQC/DWKfP8FRlE84GF0EsKl5BL2puWRUh0VcsstuYZ2anQIgPaEWZTixpJ1rTfQSB4Bxz1LcILwVRQ/Xz61dBlDbHUQ=",
    ),
    (
        P256,
        Hash::Sha512,
        "MEYCIQDVMkNdRH82bcdTXX/VXNKz6ygS/AZVs+xFgA+1OUk/rgIhAJE/08F9PffeT5emWjS94PAAsjVwaMlh4CY/Ku67jH/M",
    ),
    (
        P384,
        Hash::Sha256,
        "MGYCMQD6PBe4g1DkcvMlHub5sN0JcTT4rEeHZ95liK2GTX9XM0Mlp2xGkxvQr733pX33K38CMQCHELqyuZrggD8i94uj64iwl1yIlXrFzdWaIuMPMIOHjfHAcuvhKOX32ZKvNI6+8HY=",
    ),
    (
        P384,
        Hash::Sha512,
        "MGQCMGomorFRmgF5ynfTQT4lSEdAYP3lNLmiETFpxJtl7K7Zi1aIXHxX4UHijuto8wHQIQIwbnjwyZuLrbKXEr2V7oH0+AhObnrXefbW4aIJPiW8YLPbBXExuArnCl0PqPxzTTfR",
    ),
    (
        P521,
        Hash::Sha1,
        "MIGIAkIA0Ke9MUdSJqvZ0b3AsOtKjbWxAdPFgYchT5GturMks+MESAVCIqZSBXFnsQAjsE5B+3o3HWq5QwVdJbZZ8/gxOtsCQgFjuNd5PZUctM6ytOHTfXUEjAoB3dQX8EEr/xoTT6292ZkuiFfNsigB+F27ooIZrZ3+TVz1WRyikgLVu5nfoLjTeA==",
    ),
    (
        P521,
        Hash::Sha256,
        "MIGIAkIBU1EsOtkDF/wh0EUskw3c0oJKKC7bxMWAPJWfdWcq5Jz2Zkup4daCqVf2T5gDMGuE/4r1n0P9j3pO+I2KCU41vNcCQgCAH5lscxYvfTV2gUxMEn5rj9TA6g07NfObgfb3mwtSvsCcRiyEI1Z+vGwfHtziOSOYFAKh7636YH94wucctsD2gg==",
    ),
    (
        P521,
        Hash::Sha384,
        "MIGHAkE4qluc6tzN454NvMlfDoy7i/IlwtHGVc7djEzaEpatB0MDUb/3RLLgmmUYc7rVSCw4yU2lemgMi1vvMiMrJW7dtAJCAKM0Qi7Z066f9teyqnspkLz2E/Vc2lSGDpNivz0zcJKJlVfuqXU4mKvT7Z+j0AemIWfOzbseYnHpkIyF8CHV4RTN",
    ),
];

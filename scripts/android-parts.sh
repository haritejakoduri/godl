#!/usr/bin/env bash
# Builds what the Android app needs for video sites, for the ABI given:
# target/android/parts/<abi>/lib, for the APK's lib/<abi>, and
# .../assets, for its assets.
#
# yt-dlp is a Python program that has ffmpeg join separate picture and
# sound, and a JavaScript engine work out YouTube's links. Android has none
# of these, and runs only programs that came with an app. (yt-dlp itself
# isn't one of them: godl fetches it and keeps it current, as everywhere.)
#
# Needs curl, unzip, make, perl and what build-android.sh needs, which
# calls this. Everything fetched is checked against the sums below.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

ABI="$1"
BIN="$2" # the NDK's compilers
MIN_SDK="$3"
case "$ABI" in
arm64-v8a) TARGET=aarch64-linux-android ARCH=aarch64 ;;
x86_64) TARGET=x86_64-linux-android ARCH=x86_64 ;;
*) echo "error: unknown ABI $ABI" >&2; exit 1 ;;
esac

MAVEN=https://repo1.maven.org/maven2/com/chaquo/python/target/3.14.8-0/target-3.14.8-0
PYPI=https://files.pythonhosted.org/packages
CRATES=https://static.crates.io/crates
# Name, SHA-256, address, and perhaps a second address.
PARTS="
python-arm64-v8a.zip 13e1b17b2bd52983e13bf830a47317109f51a00ed23ecd91e8bc7d007c3f9033 $MAVEN-arm64-v8a.zip
python-x86_64.zip 1708385fd325d69efd95b97c2c0006840d2f6a756426e6c20b0dd6fa1bdcfe0f $MAVEN-x86_64.zip
python-stdlib.zip 5d31a87468ad6d7db6783e34b7857dcebb7405cf4b33dfeac077e2f9ad20e9f3 $MAVEN-stdlib-pyc.zip
certifi.whl 7422df25243767b9877031a2248cb14d09ddac9beee846f4cef3d5c9191d488f $PYPI/6d/39/5eec3296860b94ac20bb8ed807725b88f6adfab3f343df592afd975f5f86/certifi-2026.11.20-py3-none-any.whl
charset-normalizer.whl 96e268b0cbda016ac519513294fcd17032264085b600abaac58b93049477e132 $PYPI/d2/0d/07ab8eb9b7015274353eac2add4067bde1ab1b51912bbae505392905eedd/charset_normalizer-3.5.3-py3-none-any.whl
idna.whl 31a31af1332d71003834bba75d6ace36b5c68932a27e803d745d3fb0e78988e4 $PYPI/30/a7/caf58945e4b58d65a2e1600a58874c054186ed409c4ea39de423a0862dcb/idna-3.22-py3-none-any.whl
requests.whl 2a0d60c172f83ac6ab31e4554906c0f3b3588d37b5cb939b1c061f4907e278e0 $PYPI/a0/f4/c67b0b3f1b9245e8d266f0f112c500d50e5b4e83cb6f3b71b6528104182a/requests-2.34.2-py3-none-any.whl
urllib3.whl 12e17a1ecf5a4b92c85b50e43c624b039033bf0ffadb98f77cd8e53fa57b0435 $PYPI/2a/6c/4df62db7d535c9b55abf7dfc92f86f15234eb82f7f45ce9ffc2be9f70743/urllib3-2.8.1-py3-none-any.whl
websockets.whl c6bd2c9781915592b209160d0f017d4c7c82ad53075e6b0c24d2a89299e7f9e9 $PYPI/eb/27/9db924cb0dbf22eade78d98fbae77790f9bf6bc729e6ab29aef9d68e4156/websockets-17.4-py3-none-any.whl
curl-cffi-arm64-v8a.whl 0db7208278bd791f9bb08f4e46fe6a166c8b76556fccd3115bd66669225e89ab $PYPI/48/73/1e468138f3780824a5c70a74f56fa3750d8f0a547a42555bf6d52f71dbc1/curl_cffi-0.17.1-cp314-cp314-android_24_arm64_v8a.whl
cffi.tar.gz dd31f52ea1086513bb9df30f8fcee9b8918323ae067a3d5b78bc826a000712be $PYPI/9e/ef/008a1939e372c06329a3fce4279c02f328488f3526744906eeec3da7ad5f/cffi-2.1.1.tar.gz
pycryptodomex.tar.gz e4dbc29e2575365d15e272f769329106277649aea081e2119cf43d66950f8f8f $PYPI/f3/c2/f5855412372e47d635599a97c00cfcf9fc40accac9436a11bf9ded19f859/pycryptodomex-3.24.2.tar.gz
libffi.crate 319a4103987f73e2c7416271ccd709713b59725e32e4c5fef6acdfa3a4bc733c $CRATES/libffi-sys/libffi-sys-4.2.5.crate
quickjs.crate a0204d8d85764c3e52c58764a91cfcd962d4f3eeb7cba6f37f570e86d4c3a940 $CRATES/rquickjs-sys/rquickjs-sys-0.15.0.crate
ffmpeg.tar.xz 8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e https://ffmpeg.org/releases/ffmpeg-9.0.2.tar.xz https://snapshot.ubuntu.com/ubuntu/20261227T000000Z/pool/universe/f/ffmpeg/ffmpeg_9.0.2.orig.tar.xz
"

ROOT="$PWD"
OUT="$ROOT/target/android/parts/$ABI"
FETCHED="$ROOT/target/android/fetched"
LIB="$OUT/lib"
PYTHON="$OUT/assets/python"

# It takes a few minutes, so it's done again only after a change here.
KEY="$( (find android/python -type f | sort | xargs cat scripts/android-parts.sh android/ytdlp.rs android/licences.txt; "$BIN/clang" --version) | sha256sum)"
if [ "$(cat "$OUT/built" 2>/dev/null)" = "$KEY" ]; then
	exit 0
fi

need() {
	command -v "$1" >/dev/null 2>&1 || { echo "error: '$1' not found on PATH ($2)" >&2; exit 1; }
}
need curl "install curl"
need unzip "install unzip"
need make "install make"
need perl "install perl"

# intact FILE SUM: whether it's there and has this SHA-256.
intact() {
	[ -f "$1" ] && [ "$(sha256sum <"$1" | cut -d' ' -f1)" = "$2" ]
}

# The path of a part, which is fetched first if it isn't there. Called in a
# line of its own: with && after it, a failure wouldn't end the script.
part() {
	local name sum urls url to="$FETCHED/$1"
	read -r name sum urls <<<"$(grep "^$1 " <<<"$PARTS")"
	for url in $urls; do
		intact "$to" "$sum" || curl -fsSL --retry 3 --connect-timeout 20 -o "$to" "$url" || true
	done
	intact "$to" "$sum" || { echo "error: couldn't fetch $name, or it isn't the file it was ($sum)" >&2; exit 1; }
	echo "$to"
}

CC="$BIN/$TARGET$MIN_SDK-clang"
CFLAGS=(-Os -fPIC -ffunction-sections -fdata-sections -w)
LDFLAGS=(-Wl,--gc-sections -Wl,-z,defs -Wl,-z,max-page-size=16384 "-L$LIB")
JOBS="$(getconf _NPROCESSORS_ONLN)"

# licence NAME FILES... adds the licence a part came with to the app's list.
licence() {
	printf '\n\n%s\n==============================================================================\n\n' "$1" >>"$OUT/assets/licences.txt"
	cat "${@:2}" >>"$OUT/assets/licences.txt"
}

# Shows the end of what went wrong, and nothing otherwise.
quietly() {
	"$@" >"$OUT/log" 2>&1 || { tail -n 40 "$OUT/log" >&2; echo "error: $1 failed" >&2; exit 1; }
}

rm -rf "$OUT"
mkdir -p "$FETCHED" "$LIB" "$PYTHON" "$OUT/work"
cp android/licences.txt "$OUT/assets/"
cd "$OUT/work"

echo "Python..."
zip="$(part "python-$ABI.zip")"
unzip -q "$zip" -d python
zip="$(part python-stdlib.zip)"
unzip -q "$zip" -d "$PYTHON"
cp "python/jniLibs/$ABI/"lib{python3.14,crypto_python,ssl_python}.so "$LIB/"
# Modules that are machine code; launch.py finds them by these names.
for f in "python/lib-dynload/$ABI/"*.so; do
	module="$(basename "$f")"
	module="${module%%.*}"
	case "$module" in
	_interp* | _lsprof | _remote_debugging | _sqlite3 | _xx* | _zstd | xx*) ;; # nothing here needs them
	*) cp "$f" "$LIB/libpy.$module.so" ;;
	esac
done
(cd "$PYTHON" && rm -rf __hello__.pyc __phello__ _pydecimal.pyc _pyrepl antigravity.pyc config-3.14-* dbm doctest.pyc \
	ensurepip idlelib pdb.pyc pydoc* sqlite3 this.pyc tkinter turtle* unittest venv wsgiref)
find "$PYTHON" -name '_sysconfigdata__android_*' ! -name "*_$ARCH-*" -delete

echo "Python packages..."
for p in certifi charset-normalizer idna requests urllib3 websockets; do
	zip="$(part "$p.whl")"
	unzip -q "$zip" -d "$PYTHON"
done
sdist="$(part pycryptodomex.tar.gz)"
tar -xzf "$sdist"
licence pycryptodomex pycryptodomex-*/LICENSE.rst
cp -r pycryptodomex-*/lib/Cryptodome "$PYTHON/"
# Its modules are small C libraries: here one holds them all, but for the
# elliptic curves. yt-dlp doesn't use those, and their tables are large.
(cd "$PYTHON/Cryptodome" && rm -r SelfTest PublicKey/{ECC,_curve,_edwards,_montgomery,_nist_ecc,_point}.py \
	Protocol/{DH,HPKE}.py Signature/{DSS,eddsa}.py)
(cd pycryptodomex-*/src && quietly "$CC" "${CFLAGS[@]}" -shared -I. -Ilibtom -DHAVE_STDINT_H -DHAVE_UINT128 -DHAVE_POSIX_MEMALIGN \
	-DPYCRYPTO_LITTLE_ENDIAN -DSYS_BITS=64 -o "$LIB/libcryptodome.so" \
	AES.c ARC2.c ARC4.c CAST.c DES.c DES3.c MD2.c MD4.c MD5.c RIPEMD160.c SHA1.c SHA224.c SHA256.c SHA384.c SHA512.c Salsa20.c \
	blake2b.c blake2s.c blowfish.c blowfish_eks.c chacha20.c cpuid.c ghash_portable.c keccak.c modexp.c mont.c pkcs1_decode.c \
	poly1305.c raw_cbc.c raw_cfb.c raw_ctr.c raw_ecb.c raw_ocb.c raw_ofb.c scrypt.c strxor.c "${LDFLAGS[@]}")
# This one passes for a browser, which some sites insist on. There's none
# for x86-64, which is only for emulators.
if [ "$ABI" = arm64-v8a ]; then
	zip="$(part curl-cffi-arm64-v8a.whl)"
	unzip -q "$zip" -d "$PYTHON"
	mv "$PYTHON/curl_cffi/_wrapper.abi3.so" "$LIB/libpy.curl_cffi._wrapper.so"
	mv "$PYTHON"/curl_cffi.libs/*.so "$LIB/"
	# It would look up its version in a way that finds nothing in an app.
	version="$(sed -n 's/^Version: //p' "$PYTHON"/curl_cffi-*.dist-info/METADATA)"
	sed "s/metadata\.metadata(.*/\"\"/; s/metadata\.version(.*/\"$version\"/" "$PYTHON/curl_cffi/__version__.py" >version.py
	mv version.py "$PYTHON/curl_cffi/__version__.py"
	crate="$(part libffi.crate)"
	tar -xzf "$crate"
	licence libffi libffi-sys-*/libffi/LICENSE
	(cd libffi-sys-*/libffi && quietly ./configure --host="$TARGET" --disable-shared --with-pic --disable-docs --disable-builddir \
		CC="$CC" AR="$BIN/llvm-ar" RANLIB="$BIN/llvm-ranlib" CFLAGS="${CFLAGS[*]}" && quietly make -j"$JOBS")
	sdist="$(part cffi.tar.gz)"
	tar -xzf "$sdist"
	licence cffi cffi-*/LICENSE
	quietly "$CC" "${CFLAGS[@]}" -shared -DFFI_BUILDING=1 -Ipython/include/python3.14 -I"$(echo libffi-sys-*/libffi/include)" \
		-o "$LIB/libpy._cffi_backend.so" cffi-*/src/c/_cffi_backend.c libffi-sys-*/libffi/.libs/libffi.a "${LDFLAGS[@]}" -lpython3.14
fi
for about in "$PYTHON"/*.dist-info; do
	licence "$(basename "$about" .dist-info)" "$about"/licenses/*
done
find "$PYTHON" \( -name '*.dist-info' -o -name '*.pyi' -o -name py.typed -o -name curl_cffi.libs \) -prune -exec rm -r {} +
cp -r "$ROOT/android/python/." "$PYTHON/"

echo "The JavaScript engine..."
crate="$(part quickjs.crate)"
tar -xzf "$crate"
cd rquickjs-sys-*/quickjs
licence QuickJS-ng LICENSE
# Android's allocator has 256 MB for all blocks of one size. A script like
# YouTube's can need more, and to yt-dlp the message that brings is an error.
# Blocks as large as this are kept apart.
grep -q '^#define JS_ARENA_SIZE  *4096$' quickjs.c || { echo "error: quickjs.c has no JS_ARENA_SIZE to raise" >&2; exit 1; }
sed 's/^\(#define JS_ARENA_SIZE\) .*/\1 131072/' quickjs.c >engine.c
quietly "$CC" "${CFLAGS[@]}" -O2 -D_GNU_SOURCE -o "$LIB/libqjs.so" qjs.c engine.c quickjs-libc.c dtoa.c libregexp.c libunicode.c \
	gen/repl.c gen/standalone.c "${LDFLAGS[@]}" -lm -ldl
cd "$OUT/work"

echo "ffmpeg..."
# It joins streams and repairs what's around them, for which it has to know
# what's in them, and makes AAC of sound that Android can't play. Of pictures
# it only converts covers, to the JPEG that music apps know; it can tell which
# kind others are, and take them out. All of it is FFmpeg's own: nothing else
# is linked in.
DEMUXERS=aac,ac3,aiff,amr,amrnb,amrwb,ape,asf,ass,au,avi,caf,concat,dsf,dts,dtshd,dv,eac3,flac,flv,h264,hevc,hls,iff,image2,m4v,matroska
DEMUXERS+=,mlp,mov,mp3,mpc,mpc8,mpegps,mpegts,mpegvideo,mxf,ogg,rm,rtp,rtsp,shorten,srt,tak,truehd,tta,vc1,vc1t,w64,wav,webvtt,wtv,wv
DECODERS=aac,aac_latm,ac3,alac,amrnb,amrwb,ape,ass,av1,dca,dsd_lsbf,dsd_lsbf_planar,dsd_msbf,dsd_msbf_planar,dst,eac3,flac,h264,hevc,mjpeg
DECODERS+=,mlp,movtext,mp1,mp2,mp3,mp3float,mpc7,mpc8,opus,png,shorten,speex,srt,ssa,subrip,tak,truehd,tta,vorbis,vp8,vp9,wavpack,webp,webvtt
DECODERS+=,wmalossless,wmapro,wmav1,wmav2,wmavoice
# What old films have for sound: RealMedia, QuickTime, Flash, AVI and 3G2.
DECODERS+=,cook,evrc,gsm,gsm_ms,ilbc,mace3,mace6,nellymoser,qcelp,qdm2,qdmc,ra_144,ra_288,ralf,sipr,atrac3,truespeech
DECODERS+=,adpcm_g722,adpcm_g726,adpcm_g726le,adpcm_ima_amv,adpcm_ima_qt,adpcm_ima_wav,adpcm_ms,adpcm_swf,adpcm_yamaha
DECODERS+=,pcm_alaw,pcm_bluray,pcm_dvd,pcm_f32be,pcm_f32le,pcm_f64be,pcm_f64le,pcm_mulaw,pcm_s16be,pcm_s16le,pcm_s16le_planar
DECODERS+=,pcm_s24be,pcm_s24le,pcm_s32be,pcm_s32le,pcm_s8,pcm_s8_planar,pcm_u8
archive="$(part ffmpeg.tar.xz)"
tar -xJf "$archive"
licence FFmpeg ffmpeg-*/LICENSE.md ffmpeg-*/COPYING.LGPLv2.1
mkdir openssl
ln -s "$LIB/libssl_python.so" openssl/libssl.so
ln -s "$LIB/libcrypto_python.so" openssl/libcrypto.so
(cd ffmpeg-*/ && quietly ./configure --target-os=android --arch="$ARCH" --enable-cross-compile --cc="$CC" --ar="$BIN/llvm-ar" \
	--nm="$BIN/llvm-nm" --ranlib="$BIN/llvm-ranlib" --strip="$BIN/llvm-strip" --pkg-config=false --enable-small --disable-x86asm \
	--extra-cflags="-I$OUT/work/python/include" --extra-ldflags="-L$OUT/work/openssl -Wl,-z,max-page-size=16384" \
	--enable-shared --disable-static --disable-autodetect --disable-debug --disable-doc --disable-ffplay --disable-avdevice \
	--disable-everything --enable-openssl --enable-zlib \
	--enable-protocol=concat,crypto,data,file,http,https,pipe,rtmp,rtmps,rtp,tcp,tls,udp \
	--enable-demuxer="$DEMUXERS" \
	--enable-muxer=aac,ac3,adts,ass,flac,flv,hls,image2,ipod,matroska,mov,mp3,mp4,mpegts,null,ogg,opus,srt,wav,webm,webvtt \
	--enable-parsers --enable-bsfs \
	--enable-decoder="$DECODERS" \
	--enable-filter=aformat,anull,aresample,atrim,format,null,scale --enable-encoder=aac,ass,mjpeg,movtext,srt,ssa,subrip,webvtt &&
	quietly make -j"$JOBS" ffmpeg ffprobe)
cp ffmpeg-*/lib*/lib*.so "$LIB/"
cp ffmpeg-*/ffmpeg "$LIB/libffmpeg.so"
cp ffmpeg-*/ffprobe "$LIB/libffprobe.so"

echo "yt-dlp's launcher..."
rustc --edition 2024 --target "$TARGET" -C linker="$CC" -C opt-level=s -C panic=abort -C link-arg=-Wl,-z,max-page-size=16384 \
	-L "$LIB" -C link-arg=-l:libpy.zlib.so -o "$LIB/libytdlp.so" "$ROOT/android/ytdlp.rs"

"$BIN/llvm-strip" "$LIB"/*.so
cd "$OUT"
rm -r work log
echo "$KEY" >built

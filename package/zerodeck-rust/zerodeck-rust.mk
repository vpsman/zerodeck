################################################################################
#
# zerodeck-rust: the device binaries from the Cargo workspace in rust/
#
################################################################################

ZERODECK_RUST_VERSION = 1
ZERODECK_RUST_SITE = $(BR2_EXTERNAL_ZERODECK_PATH)/rust
ZERODECK_RUST_SITE_METHOD = local
ZERODECK_RUST_LICENSE = MIT, GPL-3.0-or-later (zerodeck-stream, moonlight-common-c)
ZERODECK_RUST_OVERRIDE_SRCDIR_RSYNC_EXCLUSIONS = --exclude /target --exclude /VENDOR --exclude /.cargo/vendor.toml

ZERODECK_RUST_BINS = zerodeck-update zerodeck-desk codedeck zerodeck-unlock zerodeck-stream zerodeck-net zerodeck-vpn

# The desk's alsa crate links alsa-lib, found through pkg-config; the stream
# client links OpenSSL (pairing, HTTPS, stream crypto) and Opus (audio).
ZERODECK_RUST_DEPENDENCIES = alsa-lib host-pkgconf openssl opus
ifeq ($(BR2_PACKAGE_ZBAR),y)
ZERODECK_RUST_DEPENDENCIES += zbar
ZERODECK_RUST_FEATURES = --features zerodeck-desk/zbar
endif

# Buildroot vendors cargo dependencies when it downloads a package; local
# sources are never downloaded, so vendor at build time instead: every
# build, since a rebuild re-syncs rust/ (and maybe Cargo.lock) without
# reconfiguring. The registry cache lives in $(BR_CARGO_HOME) under dl/;
# the build itself then runs --offline --locked against VENDOR/.
define ZERODECK_RUST_VENDOR
	mkdir -p $(BR_CARGO_HOME)
	cd $(@D) && flock $(BR_CARGO_HOME)/.br-lock \
		env CARGO_HOME=$(BR_CARGO_HOME) $(HOST_DIR)/bin/cargo vendor \
		--locked VENDOR > $(@D)/.cargo/vendor.toml
endef

# Buildroot's PKG_CARGO_ENV pins opt-level, LTO and codegen units from the
# global options; these come after it, so the workspace profile's choices win.
# pkg-config is Buildroot's wrapper, which points at the staging sysroot.
ZERODECK_RUST_PROFILE_ENV = \
	PKG_CONFIG="$(PKG_CONFIG_HOST_BINARY)" \
	PKG_CONFIG_ALLOW_CROSS=1 \
	OPENSSL_DIR="$(STAGING_DIR)/usr" \
	CARGO_PROFILE_RELEASE_OPT_LEVEL=s \
	CARGO_PROFILE_RELEASE_LTO=thin \
	CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1

define ZERODECK_RUST_BUILD_CMDS
	$(ZERODECK_RUST_VENDOR)
	cd $(@D) && $(TARGET_MAKE_ENV) $(PKG_CARGO_ENV) $(ZERODECK_RUST_PROFILE_ENV) \
		cargo build --config .cargo/vendor.toml --offline --locked --release $(ZERODECK_RUST_FEATURES) \
		$(foreach b,$(ZERODECK_RUST_BINS),-p $(b))
endef

define ZERODECK_RUST_INSTALL_TARGET_CMDS
	$(foreach b,$(ZERODECK_RUST_BINS) zerodeck-hdmi-audio zerodeck-bt-recovery,
		$(INSTALL) -D -m 0755 $(@D)/target/$(RUSTC_TARGET_NAME)/release/$(b) \
			$(TARGET_DIR)/usr/bin/$(b)
	)
endef

define ZERODECK_RUST_INSTALL_INIT_SYSV
	$(INSTALL) -D -m 0755 $(ZERODECK_RUST_PKGDIR)/S00guard \
		$(TARGET_DIR)/etc/init.d/S00guard
	$(INSTALL) -D -m 0755 $(ZERODECK_RUST_PKGDIR)/S02zerodeck-update \
		$(TARGET_DIR)/etc/init.d/S02zerodeck-update
endef

$(eval $(cargo-package))

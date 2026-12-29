id := "com.github.qsig-a.opendeck-n4pro.sdPlugin"

release: bump tag

package binaries="build/binaries":
    nix run .#package-plugin -- "{{binaries}}" build/opendeck-n4pro.plugin.zip

build-all: build-linux build-win build-mac

install-local: build-linux
    mkdir -p "${XDG_CONFIG_HOME:-$HOME/.config}/opendeck/plugins/{{id}}"
    install -m755 build/binaries/opendeck-n4pro-linux "${XDG_CONFIG_HOME:-$HOME/.config}/opendeck/plugins/{{id}}/opendeck-n4pro-linux"
    cp manifest.json "${XDG_CONFIG_HOME:-$HOME/.config}/opendeck/plugins/{{id}}/manifest.json"
    cp -r assets "${XDG_CONFIG_HOME:-$HOME/.config}/opendeck/plugins/{{id}}/"

bump next=`git cliff --bumped-version | tr -d "v"`:
    git diff --cached --exit-code

    echo "We will bump version to {{next}}, press any key"
    read ans

    sed -i 's/"Version": ".*"/"Version": "{{next}}"/g' manifest.json
    sed -i 's/^version = ".*"$/version = "{{next}}"/g' Cargo.toml
    nix develop --command cargo update --workspace

tag next=`git cliff --bumped-version`:
    echo "Generating changelog"
    git cliff -o CHANGELOG.md --tag {{next}}

    echo "We will now commit the changes, please review before pressing any key"
    read ans

    git add .
    git commit -m "chore(release): {{next}}"
    git tag "{{next}}"

build-linux:
    mkdir -p build/binaries
    nix build .#linux-static --out-link build/nix-linux
    install -m755 build/nix-linux/bin/opendeck-n4pro build/binaries/opendeck-n4pro-linux

build-mac:
    mkdir -p build/binaries
    nix build .#macos-universal --out-link build/nix-macos
    install -m755 build/nix-macos/bin/opendeck-n4pro build/binaries/opendeck-n4pro-mac

build-win:
    mkdir -p build/binaries
    nix build .#windows --out-link build/nix-windows
    install -m755 build/nix-windows/bin/opendeck-n4pro.exe build/binaries/opendeck-n4pro-win.exe

clean:
    sudo rm -rf target/

#!/bin/bash
# Crea nel Portachiavi (login) un certificato di firma del codice "Sail Dev", self-signed.
# Firmando ogni build con lo stesso certificato, macOS riconosce Sail come la stessa app
# e "Consenti sempre" nel Portachiavi resta valido anche dopo una ricompilazione.
# Da eseguire una volta sola. Il certificato vale solo su questo Mac.
set -euo pipefail
if security find-certificate -c "Sail Dev" >/dev/null 2>&1; then
  echo "Il certificato \"Sail Dev\" esiste già."; exit 0
fi
D=$(mktemp -d); trap 'rm -rf "$D"' EXIT
cat > "$D/cfg.cnf" <<'CNF'
[req]
distinguished_name=dn
x509_extensions=ext
prompt=no
[dn]
CN=Sail Dev
[ext]
basicConstraints=critical,CA:false
keyUsage=critical,digitalSignature
extendedKeyUsage=critical,codeSigning
CNF
P=$(openssl rand -hex 16)
openssl req -x509 -newkey rsa:2048 -nodes -keyout "$D/key.pem" -out "$D/cert.pem" -days 3650 -config "$D/cfg.cnf" 2>/dev/null
LEGACY=""; openssl pkcs12 -help 2>&1 | grep -q -- "-legacy" && LEGACY="-legacy"
openssl pkcs12 -export $LEGACY -inkey "$D/key.pem" -in "$D/cert.pem" -name "Sail Dev" -out "$D/sail.p12" -passout "pass:$P"
security import "$D/sail.p12" -k "$HOME/Library/Keychains/login.keychain-db" -P "$P" -T /usr/bin/codesign
echo "Fatto: certificato \"Sail Dev\" aggiunto al Portachiavi."

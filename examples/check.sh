#!/bin/sh
# Run from the checkout root. Everything the checker opens is synthetic or public.
set -eu
umask 077
work=$(mktemp -d /tmp/vm-example.XXXXXXXX)
trap 'rm -rf "$work"' EXIT
work=$(cd "$work" && pwd -P)
cp examples/policies.cedar "$work/"
cp "${DEKOPON_PROVIDER_COMPONENT:-vm-provider.wasm}" "$work/vm-provider.wasm"
sed -e "s|/run/dekopon/|$work/|g" -e "s|/var/lib/dekopon/|$work/|g" \
    -e "s|/etc/dekopon/|$work/|" -e "s|/opt/dekopon/providers/|$work/|" \
    -e "s|/var/run/dekopon-trust/|$work/|" examples/broker.yaml > "$work/broker.yaml"

# A throwaway RSA key and self-signed CA, with a projected volume's generation link.
openssl genrsa -out "$work/buyer.pem" 2048
openssl req -x509 -key "$work/buyer.pem" -days 1 -subj /CN=offline.example -out "$work/roots.pem"
mkdir -p "$work/kube/..fixture"
cp "$work/roots.pem" "$work/kube/..fixture/ca.crt"
ln -s ..fixture "$work/kube/..data"
for file in vm-blue vm-green kube/..fixture/token; do
    printf 'offline-placeholder-%s' "$file" > "$work/$file"
done

sed "s|/run/dekopon/|$work/|g" examples/secret-map.yaml > "$work/secret-map.yaml"
echo secureFile
dekopon-brokerd check --materialized "$work/broker.yaml"

sed '/kind: secureFile/d; s/^#    /    /' examples/secret-map.yaml > "$work/kubernetes.yaml"
sed "s|/run/dekopon/|$work/|g" "$work/kubernetes.yaml" > "$work/secret-map.yaml"
echo kubernetesTokenRequest
dekopon-brokerd check --materialized "$work/broker.yaml"

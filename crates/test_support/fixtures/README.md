# Certificado de prueba

`server.crt` y `server.key` son un certificado autofirmado para `localhost`
y `127.0.0.1` (válido hasta 2126) que usa el servidor HTTPS de los tests de
remotos. La clave es pública a propósito: no sirve para nada fuera de los
tests. Se generó con:

```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
  -keyout server.key -out server.crt -days 36500 -subj "/CN=localhost" \
  -addext "subjectAltName=DNS:localhost,IP:127.0.0.1" \
  -addext "basicConstraints=critical,CA:TRUE" \
  -addext "keyUsage=critical,digitalSignature,keyCertSign"
```

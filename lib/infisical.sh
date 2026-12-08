name=${1-}
if [[ $# != 1 || ! "$name" =~ ^[a-zA-Z0-9_.-]{1,200}$ || "$name" == . || "$name" == .. ]]; then
  printf 'Usage: kuti-secret <secret-name>\n' >&2
  exit 2
fi

config=${KUTI_INFISICAL_CONFIG-}
if [[ -z "$config" || ! -r "$config" ]]; then
  printf 'kuti-secret: no Infisical machine identity is available in this session\n' >&2
  exit 1
fi

url=$(jq -er '.url' "$config")
project=$(jq -er '.projectId' "$config")
environment=$(jq -er '.environment' "$config")
path=$(jq -er '.secretPath' "$config")
curl_flags=(--disable --proto '=https' --silent --show-error --fail --connect-timeout 5 --max-time 30)

token=$(
  jq -c '{clientId, clientSecret}' "$config" |
    curl "${curl_flags[@]}" --header 'Content-Type: application/json' --data-binary @- \
      "${url}api/v1/auth/universal-auth/login" |
    jq -er '.accessToken | select(type == "string" and test("^[A-Za-z0-9_.-]+$"))'
)

printf 'Authorization: Bearer %s\n' "$token" |
  curl "${curl_flags[@]}" --header @- --get "${url}api/v4/secrets/$name" \
    --data-urlencode "projectId=$project" --data-urlencode "environment=$environment" \
    --data-urlencode "secretPath=$path" --data-urlencode 'type=shared' |
  jq -ej '.secret | select(.secretValueHidden != true) | .secretValue | select(type == "string" and length > 0)'

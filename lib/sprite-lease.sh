keep_awake() {
  sprite-env curl -fsS --max-time 8 -X PUT -H 'Content-Type: application/json' \
    -d '{"expire":"5m"}' "http://sprite/v1/tasks/kuti-$run_id" >/dev/null
}

release_lease() {
  sprite-env curl -fsS --max-time 8 -X DELETE "http://sprite/v1/tasks/kuti-$run_id" >/dev/null
}

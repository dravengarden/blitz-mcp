#!/bin/sh
# Stands in for Node.js: the source of the start message selects a misbehavior.
read -r start
case $start in
*not-json*) echo 'not json' ;;
*unknown-type*) echo '{"type":"unknown"}' ;;
*exit*) exit 3 ;;
*environment*) echo "{\"type\":\"done\",\"value\":\"${CARGO_MANIFEST_DIR-unset}\"}" ;;
*same-id*)
  echo '{"type":"call","id":1,"symbol":"sdk.notes.search"}'
  echo '{"type":"call","id":1,"symbol":"sdk.notes.search"}'
  ;;
*forged-failure*) echo '{"type":"failed_call","id":7}' ;;
*flood*) while :; do printf xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx; done ;;
*descendant*) while :; do :; done & ;;
esac
read -r never

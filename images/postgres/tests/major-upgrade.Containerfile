ARG SOURCE
ARG TARGET
FROM ${SOURCE} AS source
FROM ${TARGET}
# Both images are built on Debian Bookworm. Retain the old executables, SQL
# and loadable modules so pg_upgrade can check/start both clusters.
COPY --from=source /usr/lib/postgresql/16/ /usr/lib/postgresql/16/
COPY --from=source /usr/share/postgresql/16/ /usr/share/postgresql/16/

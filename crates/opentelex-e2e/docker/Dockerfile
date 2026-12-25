# Dovecot (IMAP with IDLE, MOVE, CONDSTORE and special-use folders) and Postfix
# (submission). Any address @opentelex.test exists and has the password "opentelex".
FROM alpine:3.22
RUN apk add --no-cache dovecot dovecot-lmtpd openssl postfix \
    && addgroup -S vmail && install -d -o vmail -g vmail -m 0700 /srv/mail \
    && openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj "/CN=opentelex-e2e" \
        -addext "subjectAltName=DNS:localhost,IP:127.0.0.1" \
        -keyout /etc/ssl/mail.key -out /etc/ssl/mail.crt
COPY dovecot.conf /etc/dovecot/dovecot.conf
COPY recipients /etc/postfix/recipients
COPY start.sh /start.sh
RUN sh /start.sh configure && doveconf -n >/dev/null && postfix check
EXPOSE 143 465 587 993
CMD ["sh", "/start.sh"]

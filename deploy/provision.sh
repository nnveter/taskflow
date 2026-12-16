#!/usr/bin/env bash
# Первичная подготовка VPS (Ubuntu 24.04 LTS) для TaskFlow.
# Запуск от root один раз: DEPLOY_USER=deploy DOMAIN=taskflow.example.ru ADMIN_EMAIL=admin@example.ru ./provision.sh
set -euo pipefail

DEPLOY_USER="${DEPLOY_USER:-deploy}"
DOMAIN="${DOMAIN:?укажите DOMAIN}"
ADMIN_EMAIL="${ADMIN_EMAIL:?укажите ADMIN_EMAIL}"
APP_DIR=/opt/taskflow

echo "==> Обновление системы и автоматические обновления безопасности"
apt-get update && apt-get -y upgrade
apt-get install -y unattended-upgrades ufw fail2ban curl git ca-certificates
dpkg-reconfigure -f noninteractive unattended-upgrades

echo "==> Пользователь для деплоя (без пароля, вход только по ключу)"
id "$DEPLOY_USER" >/dev/null 2>&1 || adduser --disabled-password --gecos "" "$DEPLOY_USER"
install -d -m 700 -o "$DEPLOY_USER" -g "$DEPLOY_USER" "/home/$DEPLOY_USER/.ssh"
cp /root/.ssh/authorized_keys "/home/$DEPLOY_USER/.ssh/authorized_keys"
chown "$DEPLOY_USER:$DEPLOY_USER" "/home/$DEPLOY_USER/.ssh/authorized_keys"

echo "==> Усиление SSH: запрет входа root и по паролю"
sed -i -E 's/^#?PermitRootLogin .*/PermitRootLogin no/; s/^#?PasswordAuthentication .*/PasswordAuthentication no/' /etc/ssh/sshd_config
systemctl restart ssh

echo "==> Брандмауэр: открыты только SSH, HTTP, HTTPS"
ufw default deny incoming
ufw default allow outgoing
ufw allow OpenSSH
ufw allow 80/tcp
ufw allow 443/tcp
ufw --force enable

echo "==> fail2ban: блокировка перебора SSH"
cat > /etc/fail2ban/jail.local <<EOF
[sshd]
enabled = true
maxretry = 5
bantime = 1h
EOF
systemctl enable --now fail2ban

echo "==> Docker Engine и Compose plugin"
curl -fsSL https://get.docker.com | sh
usermod -aG docker "$DEPLOY_USER"
# Ротация логов контейнеров
cat > /etc/docker/daemon.json <<EOF
{ "log-driver": "json-file", "log-opts": { "max-size": "20m", "max-file": "5" } }
EOF
systemctl restart docker

echo "==> Каталог приложения"
install -d -o "$DEPLOY_USER" -g "$DEPLOY_USER" "$APP_DIR"

echo "==> Сертификат Let's Encrypt (standalone, до запуска nginx)"
apt-get install -y certbot
certbot certonly --standalone -d "$DOMAIN" -m "$ADMIN_EMAIL" --agree-tos -n
install -d "$APP_DIR/deploy/nginx/certs"
ln -sf "/etc/letsencrypt/live/$DOMAIN/fullchain.pem" "$APP_DIR/deploy/nginx/certs/server.crt"
ln -sf "/etc/letsencrypt/live/$DOMAIN/privkey.pem" "$APP_DIR/deploy/nginx/certs/server.key"
# Продление: certbot.timer уже включён пакетом; после продления перезагружаем nginx
echo "deploy-hook = docker compose -f $APP_DIR/docker-compose.yml exec nginx nginx -s reload" >> /etc/letsencrypt/cli.ini

echo "==> Ежедневная резервная копия БД в 03:00"
echo "0 3 * * * $DEPLOY_USER cd $APP_DIR && ./scripts/backup.sh >> /var/log/taskflow-backup.log 2>&1" > /etc/cron.d/taskflow-backup

echo "Готово. Далее от имени $DEPLOY_USER: git clone ... $APP_DIR && cp .env.example .env && docker compose up -d"

.PHONY: help build test check fmt clippy \
	docker docker-push docker-multi \
	package-helm helm-package helm-lint \
	release-helm publish-helm helm-release \
	release deploy deploy-helm \
	create-tag delete-tag retag

IMAGE ?= registry.tools.thaidevops.co/pertisksoft/pertisk-kos-scaler
CHART_VERSION := $(shell awk '/^version:/{print $$2; exit}' helm/pertisk-kos-scaler/Chart.yaml)
GIT_VERSION := $(shell git describe --tags --abbrev=0 2>/dev/null | sed 's/^v//')
VERSION ?= $(if $(GIT_VERSION),$(GIT_VERSION),$(CHART_VERSION))
TAG ?= $(VERSION)
PLATFORM ?= linux/amd64
PLATFORMS ?= linux/amd64,linux/arm64
CHART ?= helm/pertisk-kos-scaler
HELM_PACKAGE_DIR ?= helm/dist
HELM_CHART_REPO_URL ?= https://charts.tools.thaidevops.co
HELM_CHART_TOKEN ?=
HELM_USER ?=
HELM_PASSWORD ?=
HELM_RELEASE ?= pertisk-kos-scaler
HELM_NAMESPACE ?= pertisk-kos-scaler
HELM_VALUES ?=

help: ## Show available commands
	@grep -hE '^[a-zA-Z0-9_ -]+:.*?## ' $(MAKEFILE_LIST) | awk 'BEGIN {FS = ":.*?## "}; {printf "%-28s %s\n", $$1, $$2}'
	@echo ""
	@echo "Current: VERSION=$(VERSION) TAG=$(TAG) IMAGE=$(IMAGE)"

build: ## Build the Rust binary locally
	cargo build --release

test: ## Run unit tests
	cargo test --bin pertisk-kos-scaler

check: ## cargo check
	cargo check --bin pertisk-kos-scaler

fmt: ## Format Rust sources
	cargo fmt

clippy: ## Lint Rust sources
	cargo clippy --bin pertisk-kos-scaler -- -D warnings

docker: ## Build a local single-arch image
	chmod +x build/image.sh
	VERSION="$(TAG)" IMAGE="$(IMAGE)" ./build/image.sh "$(TAG)"

docker-push docker-multi: ## Build and push a multi-arch image (amd64 + arm64)
	chmod +x build/image.sh
	VERSION="$(TAG)" IMAGE="$(IMAGE)" PLATFORMS="$(PLATFORMS)" PUSH=1 ./build/image.sh "$(TAG)"
	@echo "Pushed multi-arch ($(PLATFORMS)): $(IMAGE):$(TAG)"

helm-lint: ## Lint the Helm chart
	helm lint $(CHART) --set mgmt.username=lint --set mgmt.password=lint

package-helm helm-package: ## Package Helm chart to helm/dist
	chmod +x build/publish-helm.sh
	VERSION="$(VERSION)" PACKAGE_ONLY=1 IMAGE="$(IMAGE)" \
		HELM_CHART_DIR="$(CHART)" RELEASE_DIR="$(HELM_PACKAGE_DIR)" \
		./build/publish-helm.sh

release-helm publish-helm helm-release: ## Package and upload the Helm chart
	chmod +x build/publish-helm.sh
	VERSION="$(VERSION)" PACKAGE_ONLY=0 IMAGE="$(IMAGE)" \
		HELM_CHART_DIR="$(CHART)" RELEASE_DIR="$(HELM_PACKAGE_DIR)" \
		HELM_CHART_REPO_URL="$(HELM_CHART_REPO_URL)" \
		HELM_CHART_TOKEN="$(HELM_CHART_TOKEN)" HELM_USER="$(HELM_USER)" HELM_PASSWORD="$(HELM_PASSWORD)" \
		./build/publish-helm.sh

release: docker-push package-helm ## Push multi-arch image, then package the Helm chart
	@echo "Release $(VERSION): $(IMAGE):$(TAG) + $(HELM_PACKAGE_DIR)/pertisk-kos-scaler-$(VERSION).tgz"

deploy-helm: ## Helm upgrade using the current VERSION tag
	helm upgrade --install $(HELM_RELEASE) $(CHART) \
		-n $(HELM_NAMESPACE) --create-namespace \
		$(if $(HELM_VALUES),-f $(HELM_VALUES),) \
		--set image.repository=$(IMAGE) \
		--set image.pinTag=true \
		--set image.tag=$(TAG)

deploy: docker-push deploy-helm ## Push multi-arch image and helm upgrade
	@echo "Deployed $(HELM_RELEASE) with $(IMAGE):$(TAG)"

create-tag: ## Create and push a git tag (TAG=1.2.5)
ifndef TAG
	$(error TAG is not set. Usage: make create-tag TAG=1.2.5)
endif
	git tag $(TAG)
	git push origin $(TAG)

delete-tag: ## Delete a git tag locally and remotely
ifndef TAG
	$(error TAG is not set. Usage: make delete-tag TAG=1.2.5)
endif
	-git tag -d $(TAG)
	-git push origin -d $(TAG)

retag: delete-tag create-tag ## Recreate and push a git tag
